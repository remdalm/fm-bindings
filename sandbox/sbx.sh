#!/bin/sh
# Run the fm-bindings Docker Sandboxes environment (sbx >= 0.54).
#
#   sandbox/sbx.sh                        create on first use, then attach (Claude Code)
#   sandbox/sbx.sh plan | create | rm     sbx env subcommands
#   sandbox/sbx.sh exec -it -- bash       shell in the running sandbox
#   sandbox/sbx.sh check                  stop the sandbox, then the host-side checks alone
#
# A session (sandbox/sbx.sh, or create) stops the sandbox when it starts and
# when it ends, which also ends any other session attached to it. exec, plan
# and the other subcommands leave it as it is, so they skip the tripwires:
# run check, which stops it, before you run git or cargo here.
#
# SBX_WEB=open adds GET and HEAD to every host beyond the kit's list, for a
# session that needs to read the wider web. SBX_NAME names the sandbox
# (fm-bindings-claude unless set), for a second checkout. A gitignored
# sandbox/local.sbxenv.yaml is merged over sbxenv.yaml. sandbox/README.md
# explains the security model.
set -eu

dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
repo=$(dirname -- "$dir")
cmd=${1:-run}
[ "$#" -gt 0 ] && shift

# The name reaches sbx arguments and a state-file name, hence the strict form.
name=${SBX_NAME:-fm-bindings-claude}
case $name in
  '' | [!abcdefghijklmnopqrstuvwxyz0123456789]* | *[!abcdefghijklmnopqrstuvwxyz0123456789._-]*)
    echo "SBX_NAME must start with a lowercase letter or digit and hold only lowercase letters, digits, '.', '_' and '-'" >&2
    exit 2
    ;;
esac
web=${SBX_WEB:-curated}
case $web in open | curated) ;; *) echo "SBX_WEB must be open or curated" >&2; exit 2 ;; esac

# The personal overlay: a regular file only, since sandbox_sum checksums its
# content and a link could point into a path the sandbox writes.
overlay="$dir/local.sbxenv.yaml"
if [ -L "$overlay" ]; then
  echo "$overlay is a symbolic link; inspect it (ls -l), then replace it with a regular file" >&2
  exit 2
fi

state="${XDG_STATE_HOME:-$HOME/.local/state}/fm-bindings-sbx"
rulefile="$state/$name.web-rule"
# One untracked-file baseline, one record of .git's configuration and one of
# target/ per checkout, named after a checksum of its path. 'sha256' in the
# baseline's name keeps a baseline in the earlier cksum format from showing
# every untracked file as changed.
key=$(printf '%s' "$repo" | cksum | tr ' ' -)
cache=${XDG_CACHE_HOME:-$HOME/.cache}
list="$cache/fm-bindings-untracked.sha256.$key.txt"
gitrec="$state/gitdir.$key"
targetrec="$state/target.$key.txt"
status=0
# 1 while the sandbox may still run, which skips the tripwires: what they read
# could change while they run, .git/config included.
live=0
warn() { printf 'WARNING: %s\n' "$*" | LC_ALL=C tr -c '[:print:]\n' '?' >&2; [ "$status" -ne 0 ] || status=3; }
exists() { sbx ls -q 2>/dev/null | grep -qxF "$name"; }
env_cmd() {
  sub=$1
  shift
  if [ -f "$overlay" ]; then
    sbx env "$sub" --name "$name" "$dir/sbxenv.yaml" "$overlay" "$@"
  else
    sbx env "$sub" --name "$name" "$dir/sbxenv.yaml" "$@"
  fi
}
# sbx env exec reads its own flags only before the environment files, so
# 'exec -it -- bash' becomes 'sbx env exec --name <name> -it <files> -- bash'.
env_exec() {
  total=$#
  found=0
  for a; do
    if [ "$found" = 0 ] && [ "$a" = -- ]; then
      found=1
      set -- "$@" "$dir/sbxenv.yaml"
      [ ! -f "$overlay" ] || set -- "$@" "$overlay"
    fi
    set -- "$@" "$a"
  done
  if [ "$found" = 0 ]; then
    echo "usage: sandbox/sbx.sh exec [flags] -- command [args...]" >&2
    return 2
  fi
  shift "$total"
  sbx env exec --name "$name" "$@"
}
# git on a checkout the sandbox writes. The tripwires run it only once
# .git/config, .git/hooks and .git/info match their record (gitdir_sum).
# fsmonitor stays off whatever the rest of .git says, and so does the
# commit-graph, a file in .git/objects/info that git log trusts for history.
g() { git -c core.fsmonitor=false -c core.commitGraph=false -c core.quotePath=false -C "$repo" "$@"; }
# Replace refs (refs/replace/) make git read one object in place of another,
# so a doctored copy of HEAD could hide a change from every check below and
# from git status and git diff; the sandbox can write them like any ref. git
# started from here ignores them.
export GIT_NO_REPLACE_OBJECTS=1
# shasum is perl, which warns on every call when LANG names a missing locale.
export PERL_BADLANG=0

# sbxenv.yaml mounts these read-only. A mount needs an existing path, and a
# missing one would leave the sandbox free to create it. They stay empty
# unless you fill them; git ignores them.
mount_points() {
  if [ ! -d "$repo/.git" ] || [ -L "$repo/.git" ]; then
    echo "$repo/.git is not a plain directory; this wrapper supports a plain checkout only" >&2
    exit 2
  fi
  if [ ! -f "$repo/.git/config" ] || [ -L "$repo/.git/config" ]; then
    echo "$repo/.git/config is not a regular file; inspect it (ls -l) before starting the sandbox" >&2
    exit 2
  fi
  for p in .git/hooks .git/info .cargo .claude target; do
    if [ -L "$repo/$p" ] || { [ -e "$repo/$p" ] && [ ! -d "$repo/$p" ]; }; then
      echo "$repo/$p is not a plain directory; inspect it (ls -l) before starting the sandbox" >&2
      exit 2
    fi
    mkdir -p "$repo/$p"
  done
}

# Read-only web: GET and HEAD to every host, scoped to this sandbox. The proxy
# intercepts TLS, so other methods get a 403 and an approval request, and the
# rule opens no raw TCP (SSH included). Kit schema v3 bounds methods only on
# literal hosts, hence a local rule; the sandbox must exist before a rule can
# be scoped to it.
web_on() {
  if [ -s "$rulefile" ] && sbx policy inspect "$(cat "$rulefile")" >/dev/null 2>&1; then return 0; fi
  out=$(sbx policy allow network --sandbox "$name" --method GET,HEAD '**') || {
    warn "couldn't add the read-only web rule; the agent reaches only the kit's hosts"
    return 0
  }
  mkdir -p "$state"
  printf '%s\n' "$out" | grep -oE '[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}' | head -n 1 >"$rulefile"
}
web_off() {
  [ -s "$rulefile" ] || return 0
  # Removing the sandbox also removes its scoped rules, so a failure is fine.
  sbx policy rm network --sandbox "$name" --id "$(cat "$rulefile")" --force >/dev/null 2>&1 || true
  rm -f "$rulefile"
}
web_apply() { if [ "$web" = open ]; then web_on; else web_off; fi; }

# Plaintext credentials anywhere in the checkout are readable by the agent, and
# anything it can read it can send out. A symlink to a file outside the
# checkout is fine: the target isn't mounted, so it dangles in the sandbox.
secrets_check() {
  [ "${SBX_ALLOW_WORKSPACE_SECRETS:-0}" != 1 ] || return 0
  # Regular files and links only: reading a FIFO the sandbox planted would hang.
  found=$(find "$repo" \( -name target -o -name .git \) -prune -o \
    \( -name .env -o -name '.env.*' \) ! -name '*.example' \( -type f -o -type l \) -print 2>/dev/null |
    while IFS= read -r f; do
      if [ -L "$f" ]; then
        t=$(readlink "$f")
        # The leading '(' keeps the patterns parseable inside $( ).
        case $t in ("$repo"/*) echo "$f" ;; (/*) ;; (*) echo "$f" ;; esac
      elif grep -Eq '^[[:space:]]*(export[[:space:]]+)?[A-Za-z_][A-Za-z0-9_]*=[[:space:]]*[^[:space:]#]' -- "$f" 2>/dev/null; then
        echo "$f"
      fi
    done)
  [ -n "$found" ] || return 0
  printf '%s\n' "Refusing to start: these files in the checkout hold values the agent could read:" \
    "$(printf '%s\n' "$found" | sed 's/^/  /')" \
    "Move each one out of the repository (a symlink back to it is fine), or set SBX_ALLOW_WORKSPACE_SECRETS=1 to start anyway." >&2
  exit 4
}

# MCP: a sandbox's gateway starts in dynamic mode, where the agent can find and
# attach any server registered with 'sbx mcp add' (mcp-find, mcp-add), with no
# approval. A local stdio server runs on this Mac, outside the sandbox, and a
# remote one acts with the login you gave it. An environment file can't ask for
# a static set (sbx 0.54), and this project uses no MCP server, so the sandbox
# doesn't start while the registry holds any.
mcp_check() {
  [ "${SBX_ALLOW_REGISTERED_MCP:-0}" != 1 ] || return 0
  if exists && sbx inspect "$name" 2>/dev/null | grep -Eq 'MCP mode:[[:space:]]+static'; then return 0; fi
  if ! out=$(sbx mcp ls --format json 2>&1); then
    printf '%s\n' "Refusing to start: 'sbx mcp ls' failed, so the servers this sandbox's agent could attach are unknown:" "$out" >&2
    exit 5
  fi
  case $(printf '%s' "$out" | tr -d ' \t\r\n') in '' | '[]' | null) return 0 ;; esac
  names=$(printf '%s\n' "$out" | sed -n 's/^    "name": "\(.*\)",*$/  \1/p')
  printf '%s\n' "Refusing to start: these MCP servers are registered with sbx, and the agent in this sandbox could attach any of them; a local one would run on this Mac:" \
    "${names:-  (see sbx mcp ls)}" \
    "Remove the ones you don't use (sbx mcp rm <name>), or set SBX_ALLOW_REGISTERED_MCP=1 to start anyway." >&2
  exit 5
}

# Everything under the given paths, one line each: a file with a SHA-256 of its
# content (X when its owner may execute it, F otherwise), a link with a SHA-256
# of its target path, a directory (D), and anything else (O, a FIFO or a
# socket) by its name alone. A file you can't read, or a directory you can't
# list, is U: what it holds is hidden from find, though cargo can still open a
# file in it by name. cksum's CRC-32 won't do: whoever writes a file can make a
# changed one of the same size match it. A newline in a name shows as '?', so
# it can't forge a line (shasum escapes the names it prints).
tree_files='t=$1; shift
  for f; do [ -r "$f" ] || printf "U - %s\000" "$f"; done | tr "\n\000" "?\n"
  shasum -a 256 -- "$@" | sed "s/^\([0-9a-f]*\)  /$t \1 /"'
tree_other='for p; do
    if [ -L "$p" ]; then printf "L %s %s\000" "$(readlink "$p" | shasum -a 256 | cut -d" " -f1)" "$p"
    elif [ ! -d "$p" ]; then printf "O - %s\000" "$p"
    elif [ -r "$p" ] && [ -x "$p" ]; then printf "D - %s\000" "$p"
    else printf "U - %s\000" "$p"; fi
  done | tr "\n\000" "?\n"'
tree_sum() {
  find "$@" -name .DS_Store -o \
    \( -type f -perm -100 -exec sh -c "$tree_files" sh X {} + \) -o \
    \( -type f -exec sh -c "$tree_files" sh F {} + \) -o \
    -exec sh -c "$tree_other" sh {} + \
    2>/dev/null | LC_ALL=C sort
}

# sandbox/ is read-only inside the VM, but root there can unmount the guard and
# rename the directory through the writable workspace (sbx env plan says so).
# This script runs on the Mac, so a swapped copy would run here next time. The
# personal overlay counts too: sbx merges it into every call.
sandbox_sum() { tree_sum "$dir"; }

# .git/config, .git/hooks and .git/info: git on this Mac runs what they say
# (hooks, fsmonitor, pagers, filters, credential helpers), and git status and
# git diff show none of them. They're read-only in the sandbox, but root there
# can lift that guard as it can for sandbox/, so the tripwires compare them
# with a record before they run git. The record is made when a session starts
# and there is none, and moves only when you accept a difference.
# .git/info/refs is left out: git gc and git repack rewrite it, for dumb-HTTP
# serving, and no git command here reads it.
gitdir_sum() {
  tree_sum "$repo/.git/config" "$repo/.git/hooks" "$repo/.git/info" |
    p="$repo/.git/info/refs" awk 'substr($0, length($1) + length($2) + 3) != ENVIRON["p"]'
}
gitdir_record() {
  mkdir -p "$state"
  gitdir_sum >"$gitrec.txt"
  # A copy of the config, to show what changed in it.
  if [ -f "$repo/.git/config" ] && [ ! -L "$repo/.git/config" ]; then
    cat -- "$repo/.git/config" >"$gitrec.config"
  else
    : >"$gitrec.config"
  fi
}
# The paths that differ from the record, then how the config differs.
gitdir_changes() {
  printf '%s\n' "$(gitdir_sum)" | LC_ALL=C comm -3 "$gitrec.txt" - |
    sed 's/^[[:space:]]*//' | cut -d' ' -f3- | LC_ALL=C sort -u |
    while IFS= read -r p; do [ -z "$p" ] || printf '  %s\n' "${p#"$repo"/}"; done
  if [ -f "$repo/.git/config" ] && [ ! -L "$repo/.git/config" ]; then
    diff -u "$gitrec.config" "$repo/.git/config" | sed '1,2d; s/^/    /' | tr '\t' ' ' || true
  fi
}

# Every file git doesn't track, ignored ones included, with a SHA-256: git
# status and git diff show none of them, and the root .gitignore's '/*' rule
# ignores any new top-level file, such as a rust-toolchain.toml, a
# .cargo/config.toml, a CLAUDE.md or an .mcp.json, which rustup, cargo and
# agents on the Mac load. target/ is left out: it has its own record. git
# skips a directory it can't list; the tripwires report those apart. As in
# tree_sum, a newline in a name shows as '?'.
untracked_scan() {
  g ls-files -z --others -- ':(exclude)target' ':(exclude,glob)**/.DS_Store' 2>/dev/null |
    xargs -0 sh -c 'cd "$0" || exit 1
      for f; do
        if [ -L "$f" ]; then printf "L %s %s\000" "$(readlink -- "$f" | shasum -a 256 | cut -d" " -f1)" "$f"
        elif [ -d "$f" ]; then printf "D - %s\000" "$f"
        elif [ -f "$f" ] && [ ! -r "$f" ]; then printf "U - %s\000" "$f"
        elif [ -f "$f" ]; then
          if [ -x "$f" ]; then t=X; else t=F; fi
          printf "%s %s %s\000" "$t" "$(shasum -a 256 <"$f" | cut -d" " -f1)" "$f"
        else printf "O - %s\000" "$f"; fi
      done | tr "\n\000" "?\n"' "$repo" | LC_ALL=C sort
}
# Before the first session, so the baseline holds only what was there before
# the sandbox ran.
untracked_baseline() {
  [ ! -f "$list" ] || return 0
  mkdir -p "$(dirname "$list")"
  untracked_scan >"$list"
  echo "Recorded the untracked-file baseline in $list" >&2
}

# A sandbox that still runs can change the checkout after the checks have read
# it. One started with 'run --detach', as sbx.sh creates it, keeps running
# after every session until 'sbx stop' (sbx docs, "Keep a sandbox running in
# the background"). Stopping it also ends any other session attached to it.
# sbx's docs don't say whether stopping a stopped sandbox fails, so a failure
# counts only when 'sbx ls' then doesn't show it stopped. Returns 1 when it
# may still run.
stop_sandbox() {
  command -v sbx >/dev/null 2>&1 || return 0
  if ! names=$(sbx ls -q 2>/dev/null); then
    warn "'sbx ls' failed, so $name couldn't be stopped. If it's running, it can still change the checkout: stop it (sbx stop $name), then run sandbox/sbx.sh check."
    return 1
  fi
  printf '%s\n' "$names" | grep -qxF "$name" || return 0
  sbx stop "$name" >/dev/null 2>&1 && return 0
  sbx ls 2>/dev/null | awk -v n="$name" '$1 == n' | grep -qiE 'stopped|exited' && return 0
  warn "'sbx stop $name' failed, and 'sbx ls' doesn't show it stopped. While it runs it can change the checkout: stop it (sbx stop $name), then run sandbox/sbx.sh check."
  return 1
}

# target/: read-only in the sandbox for the same reason as .git/config, and
# cargo here reuses what it holds, build scripts and test binaries included,
# without rebuilding them. It's recorded before the first session after a
# check, and compared once the sandbox is stopped: at the end of a session, or
# by check after exec. A difference repeats until you delete target/, or
# accept it if you built there yourself meanwhile.
target_snapshot() {
  [ ! -f "$targetrec" ] || return 0
  mkdir -p "$state"
  tree_sum "$repo/target" >"$targetrec"
}
target_compare() {
  [ -f "$targetrec" ] || return 0
  # Gone or empty (sbx.sh recreates it as a mount point): nothing to reuse.
  if [ ! -e "$repo/target" ] && [ ! -L "$repo/target" ]; then
    rm -f "$targetrec"
  elif [ -d "$repo/target" ] && [ ! -L "$repo/target" ] && [ -r "$repo/target" ] && [ -x "$repo/target" ] &&
    [ -z "$(ls -A "$repo/target")" ]; then
    rm -f "$targetrec"
  elif [ "$cmd" = check ] && [ "${SBX_ACCEPT_TARGET:-0}" = 1 ]; then
    rm -f "$targetrec"
    echo "Accepted $repo/target as it is." >&2
  elif [ "$(cat "$targetrec")" = "$(tree_sum "$repo/target")" ]; then
    rm -f "$targetrec"
  else
    warn "$repo/target changed while the sandbox ran, though it's read-only there, and cargo here would reuse what it holds. Delete it (rm -rf target) before you run cargo; if you built here yourself meanwhile, accept it with 'SBX_ACCEPT_TARGET=1 sandbox/sbx.sh check'."
  fi
}

# Don't forward the host SSH agent: through it the sandbox could authenticate
# as you to any SSH host the policy reaches, and push to origin. Set
# SBX_FORWARD_SSH_AGENT=1 to keep it, e.g. for commit signing.
# The host-side checks still use it, to ask origin what it has.
host_ssh_auth_sock=${SSH_AUTH_SOCK-}
if [ "${SBX_FORWARD_SSH_AGENT:-0}" != 1 ]; then
  unset SSH_AUTH_SOCK
fi

case $cmd in
  check) stop_sandbox || live=1 ;;
  plan)
    live=1
    mount_points
    env_cmd plan "$@" || status=$?
    ;;
  run | create | exec)
    secrets_check
    mcp_check
    mount_points
    # A session starts from a stopped sandbox, so what the records below hold
    # is this Mac's own. exec is for a sandbox that may be in use, so it
    # makes no record but target/'s, which the next check compares.
    fresh=0
    [ "$cmd" = exec ] || ! stop_sandbox || fresh=1
    if [ "$fresh" = 1 ]; then
      untracked_baseline
      if [ ! -f "$gitrec.txt" ]; then
        gitdir_record
        echo "Recorded .git/config, .git/hooks and .git/info in $gitrec.txt; they're trusted from now on, so look at them now (cat .git/config; ls -la .git/hooks .git/info)." >&2
      fi
    fi
    target_snapshot
    before=$(sandbox_sum)
    if [ "$cmd" = exec ]; then
      live=1
      env_exec "$@" || status=$?
    else
      # Creation goes through 'run --detach' rather than 'create' so that
      # run-only flags pass through; the web rule needs the sandbox to exist.
      if ! exists; then
        if [ "$cmd" = create ]; then env_cmd create "$@" || status=$?; else env_cmd run --detach "$@" || status=$?; fi
      fi
      if [ "$status" -eq 0 ]; then
        web_apply
        [ "$cmd" = create ] || env_cmd run "$@" || status=$?
      fi
      stop_sandbox || live=1
    fi
    [ "$before" = "$(sandbox_sum)" ] || warn "$dir changed during the session; review it (git diff, and local.sbxenv.yaml, which git ignores) before running sandbox/sbx.sh again."
    ;;
  rm)
    env_cmd rm "$@" || status=$?
    if exists; then live=1; else web_off; fi
    ;;
  *)
    live=1
    env_cmd "$cmd" "$@" || status=$?
    ;;
esac

# --- Tripwires ----------------------------------------------------------------
# The sandbox can write all of .git, every untracked path and the tracked
# files, and .git/config, .git/hooks and .git/info once root there lifts their
# read-only guard. These checks read files directly where they can, and run git
# only once .git's configuration matches its record, with fsmonitor and
# replace refs off.

nl='
'
gitok=0
if [ "$live" = 1 ]; then
  echo "The sandbox may still be running, so the tripwires are skipped: run sandbox/sbx.sh check, which stops it first, before you run git or cargo here." >&2
  exit "$status"
fi
if [ ! -d "$repo/.git" ] || [ -L "$repo/.git" ]; then
  warn "$repo/.git is not a plain directory; don't run git in this checkout until you've inspected it."
elif [ -e "$repo/.git/commondir" ] || [ -L "$repo/.git/commondir" ]; then
  # A .git/commondir file makes git on this host load hooks and config from
  # wherever it points. A normal checkout never has one.
  warn "$repo/.git/commondir exists; don't run git here until you've inspected (od -c) and removed it."
else
  gitok=1
  # Only check records a difference you accept, never a session.
  accept=0
  [ "$cmd" != check ] || [ "${SBX_ACCEPT_GITDIR:-0}" != 1 ] || accept=1
  if [ ! -f "$gitrec.txt" ]; then
    if [ "$accept" = 1 ]; then
      gitdir_record
      echo "Recorded .git/config, .git/hooks and .git/info in $gitrec.txt" >&2
    else
      gitok=0
      warn "there's no record of .git/config, .git/hooks and .git/info yet (sbx.sh makes one when it starts a session), so the checks that run git are skipped, and git here could run what they say. Inspect them (cat .git/config; ls -la .git/hooks .git/info), then record them with 'SBX_ACCEPT_GITDIR=1 sandbox/sbx.sh check'."
    fi
  else
    gitdiff=$(gitdir_changes)
    if [ -z "$gitdiff" ]; then
      :
    elif [ "$accept" = 1 ]; then
      gitdir_record
      echo "Recorded the accepted .git/config, .git/hooks and .git/info in $gitrec.txt" >&2
    else
      gitok=0
      warn "these differ from the record of .git/config, .git/hooks and .git/info. git on this Mac runs what they say, so don't run git here, and the checks that run git are skipped, until you've inspected each (cat, ls -la). If the change is your own, as from 'git push -u' or 'git remote add', record it with 'SBX_ACCEPT_GITDIR=1 sandbox/sbx.sh check':
$gitdiff"
    fi
  fi

  # Worktrees: git inside one, or 'git worktree remove', loads the config of
  # whatever its metadata points at. Only Claude Code's .claude/worktrees
  # (read-only in the sandbox) and worktrees outside this checkout are trusted.
  [ ! -L "$repo/.git/worktrees" ] || warn "$repo/.git/worktrees is a symlink."
  trusted=''
  for d in "$repo"/.git/worktrees/* "$repo"/.git/worktrees/.[!.]* "$repo"/.git/worktrees/..?*; do
    [ -e "$d" ] || [ -L "$d" ] || continue
    id=${d##*/} wt='' ok=1
    { [ -d "$d" ] && [ ! -L "$d" ] && [ -f "$d/commondir" ] && [ ! -L "$d/commondir" ] && [ -f "$d/gitdir" ]; } || ok=0
    [ "$ok" = 0 ] || [ "$(head -c 64 "$d/commondir")" = "../.." ] || ok=0
    [ "$ok" = 0 ] || wt=$(head -c 4096 "$d/gitdir")
    { [ "$ok" = 1 ] && [ -f "$wt" ] && [ ! -L "$wt" ] && [ "$(head -c 4096 "$wt")" = "gitdir: $repo/.git/worktrees/$id" ]; } || ok=0
    case $wt in ("$repo"/.claude/worktrees/*) ;; ("$repo"/*) ok=0 ;; esac
    if [ "$ok" = 1 ]; then
      trusted="$trusted$wt$nl"
    else
      warn "worktree '$id' (${wt:-?}) is inside this checkout or doesn't point back at it; don't run git in it or 'git worktree remove' it: delete it and $d with rm -rf."
    fi
  done

  # A .git below the top level, such as src/.git, a directory or a gitdir
  # file: git run in that directory (by you, a shell prompt, an editor) uses it,
  # its config and hooks included, and git lists no .git entry, so nothing else
  # here shows it. So does a bare repository: a directory holding a HEAD next
  # to objects/ and refs/, or a commondir file. -iname, because this Mac's file
  # system matches .GIT and head too. Only the worktrees trusted above have a
  # .git. The case patterns start with '(' because macOS /bin/sh (bash 3.2)
  # reads a lone ')' inside $( ) as its end.
  nested=$(find "$repo" -path "$repo/.git" -prune -o \( -iname .git -prune -print \) -o \
      \( -iname HEAD ! -type d -exec sh -c 'for h; do d=${h%/*}
          if [ -e "$d/commondir" ] || { [ -e "$d/objects" ] && [ -e "$d/refs" ]; }; then printf "%s\n" "$d"; fi
        done' sh {} + \) 2>/dev/null |
    while IFS= read -r p; do
      case "$nl$trusted" in (*"$nl$p$nl"*) ;; (*) printf '  %s\n' "${p#"$repo"/}" ;; esac
    done)
  [ -z "$nested" ] || warn "a .git or a bare repository below the top level: git run in that directory, by you, a shell prompt or an editor, would load its config and hooks. Delete each (rm -rf) before you open the directory:
$nested"

  # A plain clone has none of these. Alternates add object directories, whose
  # commit-graph git log in your shell reads and the verify below doesn't
  # check; .git/shallow cuts history, so a commit can hide behind its child.
  for f in objects/info/alternates objects/info/http-alternates shallow; do
    [ ! -e "$repo/.git/$f" ] && [ ! -L "$repo/.git/$f" ] ||
      warn "$repo/.git/$f exists, which a plain clone doesn't have: through it git log in your shell can show a history other than the one the objects hold. Inspect it (cat), delete it, then run this check again."
  done

  # A directory you can't list hides what it holds from find and from git
  # ls-files, so from every comparison here, while cargo and editors still
  # open a file in it by name (.cargo/config.toml, .vscode/settings.json).
  unlistable=$(find "$repo" -type d -exec sh -c 'for d; do
      [ -r "$d" ] && [ -x "$d" ] || printf "  %s\000" "${d#"$0"/}"
    done | tr "\n\000" "?\n"' "$repo" {} + 2>/dev/null) || true
  [ -z "$unlistable" ] || warn "directories you can't list, which hide what they hold from these checks; inspect each (sudo ls -la), then restore its mode (chmod u+rx) and run this check again:
$unlistable"

  if [ "$gitok" = 1 ]; then
    links=$(g ls-files -s | awk '$1 == 160000 { print "  " $4 }')
    [ -z "$links" ] || warn "gitlinks in the index (this repo has no submodules); 'git status' would run git inside them. Remove with 'git rm --cached <path>' first:
$links"

    # The index can hide a change from git status and git diff: assume-unchanged
    # and skip-worktree flags, or stat data copied from the changed file. So the
    # tracked files are hashed and compared with HEAD, and any change git
    # doesn't show is reported. The repository is small enough to hash whole.
    flagged=$(g ls-files -v | awk 'substr($0, 1, 1) ~ /[a-zS]/ { print "  " substr($0, 3) }')
    [ -z "$flagged" ] || warn "index entries flagged assume-unchanged or skip-worktree, which hides their changes from git status and git diff; clear them with 'git update-index --no-assume-unchanged --no-skip-worktree <path>':
$flagged"
    tab=$(printf '\t')
    if changed=$(g ls-tree -r --full-tree HEAD | while IFS="$tab" read -r meta path; do
        set -- $meta
        [ "$2" = blob ] || continue
        now=''
        if [ -f "$repo/$path" ] && [ ! -L "$repo/$path" ]; then
          now=$(g hash-object --no-filters -- "$path" 2>/dev/null) || now=''
        fi
        [ "$now" = "$3" ] || printf '%s\n' "$path"
      done) && shown=$(echo /; g diff --name-only HEAD); then
      hidden=$(printf '%s\n' "$changed" | sed '/^$/d' | grep -vxF -e "$shown" | sed 's/^/  /' || true)
    else
      hidden="  git failed; inspect $repo/.git before running git there"
    fi
    [ -z "$hidden" ] || warn "tracked files that differ from HEAD but that git diff doesn't show; inspect them (and 'git ls-files --debug <path>') before running cargo here:
$hidden"

    # The checks here ignore replace refs, but git in your shell doesn't.
    r=$(g for-each-ref --format='  %(refname)' refs/replace/) ||
      r="  git for-each-ref failed; inspect $repo/.git before running git there"
    [ -z "$r" ] || warn "replace refs, which make git show one object in place of another, so git status, git diff and git log could hide a change; delete each with 'git update-ref -d <ref>' before you review:
$r"

    # HEAD must name a branch. On a detached HEAD, or one naming another ref
    # (.git/HEAD can say 'ref: refs/zz/x'), commits show in neither
    # 'git status --short' nor a log of --branches.
    head_ref=$(g symbolic-ref -q HEAD) || head_ref=''
    case $head_ref in
      refs/heads/?*) ;;
      '') warn "HEAD is detached, at $(g rev-parse --short HEAD 2>/dev/null || echo '?'): 'git status --short' and 'git log --branches' don't show its commits. Review them with the log in sandbox/README.md, which includes HEAD, then check out a branch." ;;
      *) warn "HEAD names $head_ref, which isn't a branch: 'git status --short' and 'git log --branches' don't show its commits. Inspect them (git log --stat HEAD), then check out a branch." ;;
    esac

    # A symbolic ref under refs/remotes/ survives 'git fetch --prune', and the
    # branch it names then counts as pushed. Only origin/HEAD, naming one of
    # origin's remote-tracking branches, is expected.
    syms=$(g for-each-ref --format='%(refname) %(symref)' refs/remotes/ |
      while read -r ref target; do
        [ -n "$target" ] || continue
        case $ref:$target in (refs/remotes/origin/HEAD:refs/remotes/origin/?*) continue ;; esac
        printf '  %s -> %s\n' "$ref" "$target"
      done)
    [ -z "$syms" ] || warn "symbolic refs under refs/remotes/, which no fetch updates, so the commits they name count as pushed; delete each with 'git symbolic-ref -d <ref>':
$syms"

    # The object store. A rewritten object, such as a tree under HEAD, can hide
    # a change from every git command, the hash comparison above included;
    # git fsck checks that each object matches its name. The commit-graph,
    # which git log in your shell reads, is checked apart: a repack that drops
    # an unreachable commit leaves it stale too, harmlessly.
    if ! fsck=$(g fsck --no-dangling --no-progress 2>&1); then
      warn "git fsck fails, so git's view of this checkout can't be trusted: don't review or run cargo here until you've found out why (an origin/HEAD left dangling after origin renamed its default branch is fixed with 'git remote set-head origin -a'):
$(printf '%s\n' "$fsck" | head -n 20 | sed 's/^/  /')"
    fi
    # Rewriting the graph in place ('git commit-graph write --split=replace')
    # would copy its parents from the bad one, so the fix deletes it.
    g -c core.commitGraph=true commit-graph verify --no-progress >/dev/null 2>&1 ||
      warn "the commit-graph doesn't match the objects, so git log in your shell can miss commits. Delete it (rm -rf .git/objects/info/commit-graph .git/objects/info/commit-graphs; git works without it and rebuilds it at its next gc), then run this check again."

    # What counts as pushed: what origin has by its own account (git
    # ls-remote, with your SSH agent), since every ref here, remote-tracking
    # ones included, is the sandbox's to write. Offline, origin's non-symbolic
    # remote-tracking branches stand in, and the check says so.
    if tips=$([ -z "$host_ssh_auth_sock" ] || export SSH_AUTH_SOCK="$host_ssh_auth_sock"
        g ls-remote origin 'refs/heads/*'); then
      tips=$(printf '%s\n' "$tips" | cut -f1)
    else
      warn "couldn't ask origin which commits it has (git ls-remote origin), so origin's remote-tracking branches, which the sandbox can rewrite, counted as pushed below. Run this check again online."
      tips=$(g for-each-ref --format='%(objectname) %(refname) %(symref)' refs/remotes/origin/ |
        awk '$2 != "refs/remotes/origin/HEAD" && $3 == "" { print $1 }')
    fi

    # Paths the Mac runs or loads as configuration, which a normal change
    # doesn't touch. Committed changes don't show in git diff, and git plumbing
    # can commit to read-only paths. Your own commits show too until you push
    # them. HEAD counts, for a commit on a detached HEAD. A tip origin has that
    # this checkout lacks can't hide anything here, so it's left out, though
    # commits under it then show as unpushed until you fetch.
    have=$(printf '%s\n' "$tips" | while IFS= read -r t; do
        [ -z "$t" ] || ! g cat-file -e "$t^{commit}" 2>/dev/null || printf '%s\n' "$t"
      done)
    hint=''
    [ "$(printf '%s\n' "$have" | sed '/^$/d' | wc -l)" = "$(printf '%s\n' "$tips" | sed '/^$/d' | wc -l)" ] ||
      hint=" (origin has commits this checkout lacks, so some of these may be pushed already: run 'git fetch origin', then this check again)"
    c=$(printf '%s\n' "$have" | sed '/^$/d; s/^/^/' |
        g log --stdin HEAD --branches --format='  %h %s' -- sandbox .claude .cargo .github .gitignore \
        rust-toolchain rust-toolchain.toml ':(glob)**/CLAUDE.md' ':(glob)**/AGENTS.md' ':(glob)**/.mcp.json') ||
      c="  git log failed; inspect $repo/.git before running git there"
    [ -z "$c" ] || warn "unpushed commits change paths this Mac runs or loads as configuration; review each with 'git show <sha>'$hint:
$c"
  fi
fi

# A staged change is reviewed with diff, which shows a symbolic link as the
# file it points to, and copied with rsync -rtp, which takes files and
# directories only (sandbox/README.md, Changing sandbox/ or .claude/).
odd=$(find "$repo/staging" ! -type f ! -type d 2>/dev/null |
  while IFS= read -r f; do printf '  %s\n' "${f#"$repo"/}"; done)
[ -z "$odd" ] || warn "staging/ holds entries that are neither files nor directories; delete them before you review or apply a staged change:
$odd"

# Untracked files, compared with the baseline. The baseline only moves once
# nothing new is pending, so the warning repeats until you accept it. The scan
# runs git, so it waits for .git's configuration to match its record.
if [ "$gitok" = 1 ]; then
  now=$(untracked_scan)
  if [ -f "$list" ]; then
    new=$(printf '%s\n' "$now" | LC_ALL=C comm -13 "$list" - | sed '/^$/d')
    if [ -n "$new" ] && [ "${SBX_ACCEPT_UNTRACKED:-0}" != 1 ]; then
      keep=1
      warn "new or changed files that git doesn't track (git status shows none of them at the top level); review each, then record them with 'SBX_ACCEPT_UNTRACKED=1 sandbox/sbx.sh check':
$(printf '%s\n' "$new" | cut -d' ' -f3- | sed 's/^/  /')"
    fi
  else
    echo "Recorded the untracked-file baseline in $list" >&2
  fi
  [ "${keep:-0}" = 1 ] || { mkdir -p "$(dirname "$list")" && printf '%s\n' "$now" >"$list"; }
fi

target_compare

exit "$status"
