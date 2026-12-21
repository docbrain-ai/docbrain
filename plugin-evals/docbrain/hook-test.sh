#!/bin/sh
# Runs the plugin's hook command the way Claude Code runs it, in sh, bash, zsh and dash (each one present): with no
# docbrain CLI on PATH, with a docbrain file that can't run, and with stand-ins for a CLI that works and one that fails.
# It needs no server, no key and no model, and it costs nothing.
#
#   sh plugin-evals/docbrain/hook-test.sh [hooks.json]
#
# The hook always exits 0. Claude Code reads exit 2 as "block this write" and any other non-zero exit as a failed
# hook, and a released CLI that doesn't know `--hook` exits 3 (1.6.6 and later) or 2 (older). When the CLI runs and
# exits 0, the hook passes its output through unchanged. Otherwise the hook reads its whole input and prints one line
# of JSON, the shape the CLI's own hook prints when DocBrain didn't check, saying why: the CLI is missing, or it is too
# old for the hook or failed.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
hooks=${1:-"$here/../../plugins/docbrain/hooks/hooks.json"}
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
fails=0

fail() {
  echo "FAIL: $*"
  fails=$((fails + 1))
}

# The one hook entry: its matcher, its timeout, and its command.
python3 -I - "$hooks" > "$tmp/entry" <<'PY'
import json, sys
entries = json.load(open(sys.argv[1]))["hooks"]["PreToolUse"]
assert len(entries) == 1, entries
hooks = entries[0]["hooks"]
assert len(hooks) == 1, hooks
print(entries[0]["matcher"])
print(hooks[0]["timeout"])
print(hooks[0]["command"])
PY
matcher=$(sed -n 1p "$tmp/entry")
timeout=$(sed -n 2p "$tmp/entry")
command=$(sed -n '3,$p' "$tmp/entry")
[ "$matcher" = "Write|Edit|MultiEdit|NotebookEdit" ] || fail "matcher is '$matcher'"
[ "$timeout" = "2" ] || fail "timeout is '$timeout'"

# A PATH with the tools a shell needs and no docbrain on it.
bare=/usr/bin:/bin
if PATH=$bare command -v docbrain > /dev/null 2>&1; then
  echo "cannot test: $bare holds a docbrain" >&2
  exit 2
fi

# A stand-in CLI that keeps its arguments and input, prints one line and exits 0.
mkdir "$tmp/ok"
cat > "$tmp/ok/docbrain" <<SH
#!/bin/sh
printf '%s\n' "\$*" > "$tmp/args"
cat > "$tmp/got"
printf '%s\n' '{"stand-in":"passed through"}'
exit 0
SH
printf '%s\n' '{"stand-in":"passed through"}' > "$tmp/ok.out"

# One that reads its input, prints nothing and exits 0, as the CLI's hook does outside a git checkout.
mkdir "$tmp/empty"
printf '#!/bin/sh\ncat > /dev/null\nexit 0\n' > "$tmp/empty/docbrain"

# Ones that print a line and an error, read none of their input and exit N, as a released CLI does on `--hook`.
for n in 1 2 3 126; do
  mkdir "$tmp/fail$n"
  cat > "$tmp/fail$n/docbrain" <<SH
#!/bin/sh
printf '%s\n' '{"stand-in":"must not pass"}'
echo "error: unexpected argument '--hook' found" >&2
exit $n
SH
done
chmod +x "$tmp/ok/docbrain" "$tmp/empty/docbrain" "$tmp"/fail*/docbrain

# A docbrain file that can't run: no execute bit. bash and dash would exit 126 on it.
mkdir "$tmp/noexec"
printf '#!/bin/sh\nexit 0\n' > "$tmp/noexec/docbrain"
chmod 644 "$tmp/noexec/docbrain"

input='{"hook_event_name":"PreToolUse","tool_name":"Edit","cwd":"/repo","tool_input":{"file_path":"/repo/charts/api/values.yaml"}}'
printf '%s' "$input" > "$tmp/input"
# A write's whole new content rides in the input, so a large one too: 2 MiB, past any pipe buffer.
head -c 2097152 /dev/zero | tr '\0' 'a' > "$tmp/large"

missing='DocBrain not checked: the docbrain CLI is not installed'
failed() {
  echo "DocBrain not checked: the docbrain CLI is too old for this hook or failed (exit $1)"
}

# The output is exactly one line: the hook's JSON with this not-checked line.
is_not_checked() {
  python3 -I - "$1" "$2" <<'PY'
import json, sys
text = open(sys.argv[1]).read()
assert text.endswith("\n") and text.count("\n") == 1, repr(text)
want = {"hookSpecificOutput": {"hookEventName": "PreToolUse", "additionalContext": sys.argv[2]}}
assert json.loads(text) == want, repr(text)
PY
}

# run <shell> <PATH>: the hook on the small input; its exit code in $code, its output in $tmp/out and $tmp/err.
run() {
  set +e
  PATH="$2" "$1" -c "$command" < "$tmp/input" > "$tmp/out" 2> "$tmp/err"
  code=$?
  set -e
}

# piped <shell> <PATH>: the hook on the 2 MiB input through a pipe; the writer's exit code lands in $tmp/writer.
piped() {
  set +e
  { cat "$tmp/large"; echo $? > "$tmp/writer"; } | PATH="$2" "$1" -c "$command" > "$tmp/out" 2> "$tmp/err"
  code=$?
  set -e
}

ran=0
for shell in sh bash zsh dash; do
  sh_path=$(command -v "$shell" 2> /dev/null) || continue
  ran=$((ran + 1))

  # 1. No CLI: exit 0, the one JSON line, nothing on standard error.
  run "$sh_path" "$bare"
  [ "$code" -eq 0 ] || fail "$shell, no CLI: exit $code, stderr: $(cat "$tmp/err")"
  [ -s "$tmp/err" ] && fail "$shell, no CLI: stderr: $(cat "$tmp/err")"
  is_not_checked "$tmp/out" "$missing" 2> "$tmp/why" || fail "$shell, no CLI: output: $(cat "$tmp/out") ($(tail -1 "$tmp/why"))"

  # 2. No CLI, a 2 MiB input through a pipe: the hook reads all of it, so the writer never fails.
  piped "$sh_path" "$bare"
  [ "$code" -eq 0 ] || fail "$shell, no CLI, large input: exit $code"
  [ "$(cat "$tmp/writer")" = "0" ] || fail "$shell, no CLI, large input: the writer exited $(cat "$tmp/writer")"
  is_not_checked "$tmp/out" "$missing" 2> "$tmp/why" || fail "$shell, no CLI, large input: output: $(cat "$tmp/out")"

  # 3. A docbrain on PATH that can't run: the same as no CLI, and nothing on standard error.
  run "$sh_path" "$tmp/noexec:$bare"
  [ "$code" -eq 0 ] || fail "$shell, CLI not executable: exit $code, stderr: $(cat "$tmp/err")"
  [ -s "$tmp/err" ] && fail "$shell, CLI not executable: stderr: $(cat "$tmp/err")"
  is_not_checked "$tmp/out" "$missing" 2> "$tmp/why" || fail "$shell, CLI not executable: output: $(cat "$tmp/out") ($(tail -1 "$tmp/why"))"

  # 4. The CLI exits 0: it runs with the hook's arguments, gets the input, and its output passes through unchanged.
  rm -f "$tmp/args" "$tmp/got"
  run "$sh_path" "$tmp/ok:$bare"
  [ "$code" -eq 0 ] || fail "$shell, CLI: exit $code"
  cmp -s "$tmp/ok.out" "$tmp/out" || fail "$shell, CLI: output: $(cat "$tmp/out")"
  [ "$(cat "$tmp/args" 2> /dev/null)" = "context --hook claude-code" ] || fail "$shell, CLI: args: $(cat "$tmp/args" 2> /dev/null)"
  cmp -s "$tmp/input" "$tmp/got" || fail "$shell, CLI: the stand-in did not get the input unchanged"

  # 5. The CLI exits 0 and prints nothing: the hook prints nothing either.
  run "$sh_path" "$tmp/empty:$bare"
  [ "$code" -eq 0 ] || fail "$shell, CLI with no output: exit $code"
  [ -s "$tmp/out" ] && fail "$shell, CLI with no output: output: $(cat "$tmp/out")"

  # 6. The CLI exits 1, 2, 3 or 126: exit 0, the one JSON line with its exit code, and none of the CLI's output.
  for n in 1 2 3 126; do
    run "$sh_path" "$tmp/fail$n:$bare"
    [ "$code" -eq 0 ] || fail "$shell, CLI exits $n: exit $code"
    is_not_checked "$tmp/out" "$(failed "$n")" 2> "$tmp/why" || fail "$shell, CLI exits $n: output: $(cat "$tmp/out") ($(tail -1 "$tmp/why"))"
  done

  # 7. A CLI that exits 3 without reading a 2 MiB piped input: the hook reads the rest, so the writer never fails.
  piped "$sh_path" "$tmp/fail3:$bare"
  [ "$code" -eq 0 ] || fail "$shell, CLI exits 3, large input: exit $code"
  [ "$(cat "$tmp/writer")" = "0" ] || fail "$shell, CLI exits 3, large input: the writer exited $(cat "$tmp/writer")"
  is_not_checked "$tmp/out" "$(failed 3)" 2> "$tmp/why" || fail "$shell, CLI exits 3, large input: output: $(cat "$tmp/out")"
done

[ "$ran" -gt 0 ] || { echo "cannot test: no shell found" >&2; exit 2; }
if [ "$fails" -gt 0 ]; then
  echo "hook-test: $fails failed, $ran shells"
  exit 1
fi
echo "hook-test: ok, $ran shells"
