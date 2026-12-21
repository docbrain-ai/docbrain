#!/bin/sh
# Runs the plugin's hook command the way Claude Code runs it, in sh, bash and zsh (each one present), with and
# without the docbrain CLI on PATH. It needs no server, no key and no model, and it costs nothing.
#
#   sh plugin-evals/docbrain/hook-test.sh [hooks.json]
#
# Without the CLI, the hook must exit 0, read its whole input, and print the one line of JSON the CLI's own hook
# prints when DocBrain didn't check, so Claude Code shows the agent a line instead of an error on every write. With
# the CLI, the hook must run `docbrain context --hook claude-code` and pass its input, output and exit code through.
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

# A stand-in CLI that keeps its arguments and input, prints one line and exits 5.
mkdir "$tmp/bin"
cat > "$tmp/bin/docbrain" <<SH
#!/bin/sh
printf '%s\n' "\$*" > "$tmp/args"
cat > "$tmp/got"
printf '%s\n' '{"stand-in":"passed through"}'
exit 5
SH
chmod +x "$tmp/bin/docbrain"

input='{"hook_event_name":"PreToolUse","tool_name":"Edit","cwd":"/repo","tool_input":{"file_path":"/repo/charts/api/values.yaml"}}'
printf '%s' "$input" > "$tmp/input"
# A write's whole new content rides in the input, so a large one too: 2 MiB, past any pipe buffer.
head -c 2097152 /dev/zero | tr '\0' 'a' > "$tmp/large"

expected='{"hookSpecificOutput":{"hookEventName":"PreToolUse","additionalContext":"DocBrain not checked: the docbrain CLI is not installed"}}'

is_expected() {
  python3 -I - "$1" "$expected" <<'PY'
import json, sys
text = open(sys.argv[1]).read()
assert text.endswith("\n") and text.count("\n") == 1, repr(text)
assert json.loads(text) == json.loads(sys.argv[2]), text
PY
}

ran=0
for shell in sh bash zsh; do
  sh_path=$(command -v "$shell" 2> /dev/null) || continue
  ran=$((ran + 1))

  # 1. No CLI: exit 0, the one JSON line, nothing on standard error.
  set +e
  PATH=$bare "$sh_path" -c "$command" < "$tmp/input" > "$tmp/out" 2> "$tmp/err"
  code=$?
  set -e
  [ "$code" -eq 0 ] || fail "$shell, no CLI: exit $code, stderr: $(cat "$tmp/err")"
  [ -s "$tmp/err" ] && fail "$shell, no CLI: stderr: $(cat "$tmp/err")"
  is_expected "$tmp/out" 2> "$tmp/why" || fail "$shell, no CLI: output: $(cat "$tmp/out") ($(tail -1 "$tmp/why"))"

  # 2. No CLI, a 2 MiB input through a pipe: the hook reads all of it, so the writer never fails.
  set +e
  { cat "$tmp/large"; echo $? > "$tmp/writer"; } | PATH=$bare "$sh_path" -c "$command" > "$tmp/out" 2> "$tmp/err"
  code=$?
  set -e
  [ "$code" -eq 0 ] || fail "$shell, no CLI, large input: exit $code"
  [ "$(cat "$tmp/writer")" = "0" ] || fail "$shell, no CLI, large input: the writer exited $(cat "$tmp/writer")"
  is_expected "$tmp/out" 2> "$tmp/why" || fail "$shell, no CLI, large input: output: $(cat "$tmp/out")"

  # 3. The CLI on PATH: it runs with the hook's arguments, gets the input, and its output and exit code pass through.
  rm -f "$tmp/args" "$tmp/got"
  set +e
  PATH="$tmp/bin:$bare" "$sh_path" -c "$command" < "$tmp/input" > "$tmp/out" 2> "$tmp/err"
  code=$?
  set -e
  [ "$code" -eq 5 ] || fail "$shell, CLI: exit $code, want the stand-in's 5"
  [ "$(cat "$tmp/out")" = '{"stand-in":"passed through"}' ] || fail "$shell, CLI: output: $(cat "$tmp/out")"
  [ "$(cat "$tmp/args" 2> /dev/null)" = "context --hook claude-code" ] || fail "$shell, CLI: args: $(cat "$tmp/args" 2> /dev/null)"
  cmp -s "$tmp/input" "$tmp/got" || fail "$shell, CLI: the stand-in did not get the input unchanged"
done

[ "$ran" -gt 0 ] || { echo "cannot test: no shell found" >&2; exit 2; }
if [ "$fails" -gt 0 ]; then
  echo "hook-test: $fails failed, $ran shells"
  exit 1
fi
echo "hook-test: ok, $ran shells"
