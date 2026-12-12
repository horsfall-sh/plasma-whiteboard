# The local whiteboard

A Claude session on your own machine can open a whiteboard, draw on it and save it
with **no join code and no admission step**. Nothing leaves the machine.

## Set up (once)

```sh
make local        # builds relay/target/release/wb-relay and prints the next line
claude mcp add whiteboard -- "$(pwd)/relay/target/release/wb-relay" local-mcp
```

Optional flags after `local-mcp`: `--data DIR` (default `.whiteboard/` in the current
folder) and `--board NAME` (open that board at start). Then ask Claude to "make a
whiteboard".

## What happens

- `wb-relay local-mcp` is the bridge Claude talks to over stdio. On first use it starts a
  relay on `127.0.0.1` only, on a free port, and signs itself in with a key made for that
  run. Claude never asks you for a code or a key.
- The relay may stay up after Claude closes, for 30 minutes of quiet, then it exits.
- Several Claude sessions can use one board at once; each has its own name and layer.
- Open the link a tool returns in a browser on the same machine to watch or edit.

## Tools

`wb_create`, `wb_open`, `wb_boards`, `wb_save` and `wb_load`, plus the usual drawing and
export tools. Changes are saved a moment after you stop; `wb_save` saves at once.

## Where things are kept

`.whiteboard/` in your project:

| Folder | Holds |
|---|---|
| `boards/<name>.wb.json` | the board, in this project's own format. Reload it with `wb_load`. |
| `exports/` | SVG exports |
| `assets/` | reserved |
| `secrets/` | keys, mode 0700, never shared |

The folder ignores itself in git: its `.gitignore` is `*` then `!.gitignore`. A
`.gitignore` that is already there is never overwritten. To track your exports, edit that
file so it reads:

```
*
!.gitignore
!exports/
!exports/**
```

## Safety

The relay refuses a non-loopback bind, any request with a browser `Origin` on the local
routes, and any `Host` that is not `127.0.0.1`, `localhost` or `[::1]`. The public `/mcp`
endpoint is unchanged. `make local-e2e` checks the whole path end to end.
