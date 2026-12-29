# fm-bindings sandbox

Runs Claude Code in a Docker Sandboxes (`sbx` ≥ 0.54) Linux microVM, in YOLO
mode. The VM can't build the Swift bridge or run the model, so the agent
checks the Rust side there, and you run `cargo test` on the Mac.

| File | Purpose |
| --- | --- |
| `sbxenv.yaml` | Environment: kit, mounts (read-only guards), env vars, resources |
| `fm-bindings/spec.yaml` | Kit: Rust toolchain, network allow/deny lists, agent instructions |
| `sbx.sh` | Wrapper: safety checks before start, tripwires after |
| `check.sh` | The checks that work on Linux |

## Use

```bash
sandbox/sbx.sh                          # start Claude Code (creates the sandbox on first use)
SBX_WEB=open sandbox/sbx.sh             # same, able to read any web page
sandbox/sbx.sh exec -- sandbox/check.sh # Linux checks
sandbox/sbx.sh check                    # stop the sandbox, then the tripwires
sandbox/sbx.sh rm                       # remove; needed after kit, mount or resource changes
```

Always go through `sbx.sh`: a bare `sbx run` skips the guards and checks.
A session stops the sandbox when it starts and when it ends, so nothing in it
can change the checkout afterwards; that also ends any other session attached
to it. `exec`, `plan` and the other subcommands leave the sandbox as it is, so
they skip the tripwires: run `sandbox/sbx.sh check`, which stops it, before
you run git or cargo here.
Personal overrides (CPU, memory) go in the gitignored `local.sbxenv.yaml`.

`check.sh` runs rustfmt, clippy for the Apple targets, rustdoc, and the unit
tests, with `DOCS_RS=1` so `build.rs` skips the bridge. The integration tests,
the doctests and the examples need the Mac.

## Before you run cargo on the Mac

`cargo` runs `build.rs` and the tests the agent wrote, as you. So does an
editor's rust-analyzer, so close the project in your editor during a session.
Review first, starting with `sbx.sh check`: git itself runs what
`.git/config` and `.git/hooks` say, and the check looks at them before any
git it starts. Git that starts on its own runs earlier, so until the check
passes, keep Git clients such as Fork closed, and use a shell whose prompt
doesn't run git in the checkout.

```bash
sandbox/sbx.sh check
git fetch --prune origin
export GIT_NO_REPLACE_OBJECTS=1
git status --short --branch && git diff HEAD
git -c core.commitGraph=false log --stat HEAD --branches --not --exclude=origin/HEAD --remotes=origin
```

The sandbox can write every ref and every object, so the review doesn't take
them on trust: `--prune` and `--remotes=origin` drop remote-tracking refs it
could plant to make its commits look pushed, `HEAD` shows commits on a
detached HEAD, `GIT_NO_REPLACE_OBJECTS` keeps git from showing a planted
replacement in place of a commit, and `core.commitGraph=false` makes `git log`
read history from the commits themselves. A symbolic ref planted under
`refs/remotes/origin/` survives `--prune`, though, so act on what
`sbx.sh check` reports before you review. The check asks origin itself
(`git ls-remote`, with your SSH agent) which commits it has.

`sbx.sh check` flags what `git status` misses:
- a change to `.git/config`, `.git/hooks` or `.git/info` since their record;
  until you've inspected it, the check runs no git. After a change of your
  own, such as from `git push -u`, `git checkout -b <name> origin/<name>` or
  `git branch -d`, accept it with `SBX_ACCEPT_GITDIR=1 sandbox/sbx.sh check`;
- a `.git` or a bare repository below the top level, such as `src/.git`: git
  run in that directory (by a shell prompt or an editor too) loads its config
  and hooks, so delete it before you `cd` there;
- new or changed untracked files (`.gitignore`'s `/*` hides any new top-level
  file, such as a `rust-toolchain.toml` or `.cargo/config.toml`); accept them
  with `SBX_ACCEPT_UNTRACKED=1 sandbox/sbx.sh check`;
- directories you can't list, which hide what they hold from every check;
- tracked files changed but hidden from `git diff` through the index;
- replace refs, a HEAD that isn't on a branch, symbolic refs under
  `refs/remotes/`, objects that `git fsck` rejects, a commit-graph that
  `git commit-graph verify` rejects, and alternates or `.git/shallow`;
- `.git/commondir`, worktrees, gitlinks, and unpushed commits to config paths.

At the end of a session, `sbx.sh` also reports a change to `sandbox/`. It
reports one to `target/` once the sandbox is stopped (after `exec`, at the
next check), and repeats it until you delete `target/`, or accept it with
`SBX_ACCEPT_TARGET=1 sandbox/sbx.sh check` if you built there yourself
meanwhile. Both are read-only in the sandbox.

## Security model

- Read-only in the VM: `sandbox/`, `.claude/`, `.cargo/`, `target/`,
  `.git/hooks`, `.git/config`, `.git/info`. The agent has sudo there, and root
  can lift these guards, so `sbx.sh` compares `sandbox/` before and after a
  session, `target/` from before a session until the sandbox is stopped,
  `.git/config`, `.git/hooks` and `.git/info` with a record, and `.claude/`
  and `.cargo/` with the untracked-file baseline.
- No SSH agent, no GitHub or crates.io token. Claude's credential is a proxy
  placeholder. The agent commits locally, and you push.
- Network: reads of the kit's toolchain, GitHub and docs hosts, plus git
  clone and fetch. Anything else waits for approval
  (`sbx policy approval ls`). The kit denies crates.io and GitHub writes
  (publish, push, API writes), URL relays and known drop points, whatever your
  global policy allows.
- The MCP gateway lets the agent attach any server registered with
  `sbx mcp add`, and local ones run on the Mac, so `sbx.sh` refuses to start
  while `sbx mcp ls` lists any.
- Exfiltration is narrowed, not prevented: the model API takes anyone's key.
  Keep secrets out of the session and out of unpushed branches.

One-time: `sbx settings set ssh.agentForwardingEnabled false`, and keep
`sbx secret ls` free of a `github` secret.

## Changing `sandbox/` or `.claude/`

The agent writes proposed changes under `staging/sandbox/` or
`staging/claude/`. Review them with `diff -ru --unidirectional-new-file
sandbox staging/sandbox`, apply them with `rsync -rtp staging/sandbox/
sandbox/`, then delete `staging/`. Recreate the sandbox if the kit changed.
