//! An MCP server over standard input and output that outlives its input.

use std::fs;
use std::path::Path;

/// The configuration of an MCP server named `stubborn` that writes its
/// process id to `pid`, answers a session's start, and once its input ends
/// sleeps on, as a server that doesn't watch its input does. Its script is
/// written in `dir`.
pub(crate) fn stubborn_server(dir: &Path, pid: &Path) -> String {
    let script = dir.join("stubborn.sh");
    fs::write(
        &script,
        format!(
            r#"echo $$ > '{}'
while IFS= read -r line; do
  case $line in *'"id":'*) ;; *) continue ;; esac
  id=${{line#*'"id":'}}
  id=${{id%%,*}}
  id=${{id%%'}}'*}}
  case $line in
    *'"method":"initialize"'*)
      result='{{"protocolVersion":"2025-11-25","capabilities":{{"tools":{{}}}},"serverInfo":{{"name":"stubborn","version":"1"}}}}' ;;
    *'"method":"tools/list"'*) result='{{"tools":[]}}' ;;
    *) result='{{}}' ;;
  esac
  printf '{{"jsonrpc":"2.0","id":%s,"result":%s}}\n' "$id" "$result"
done
exec sleep 60
"#,
            pid.display()
        ),
    )
    .unwrap();
    format!(
        "[mcp_servers.stubborn]\ncommand = \"sh\"\nargs = [\"{}\"]\n",
        script.display()
    )
}
