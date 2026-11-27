---
name: jujutsu
description: "REQUIRED for every version-control task in a Jujutsu workspace (`jj root` succeeds): status, diff, log, commit/describe, bookmark, push/fetch, PR, rebase, split, squash, conflict, operation recovery, or workspace work. Use jj exclusively; this skill provides a non-interactive inspect-act-verify protocol and prevents agents from mutating the wrong working-copy commit."
---

# Jujutsu Agent Protocol

Use this protocol whenever `jj root` succeeds from the current directory. Do not translate a Git workflow command-for-command; reason from jj's working-copy commit and graph.

## Non-negotiable rules

- Use `jj` exclusively for VCS operations. Do not run raw `git` commands in a jj repo, including a colocated `.jj/` + `.git/` repo.
- Never run `jj git push` unless the user explicitly said **push**. Preparing, committing, shipping, or opening a PR does not imply permission to push.
- Never use interactive/editor forms (`-i`, `--interactive`, bare commands that open an editor, `jj resolve`, or `jj diffedit`). Supply messages with `-m`.
- Before editing or mutating history, inspect the full status, graph position, and relevant diff. Do not assume `@` is where a previous agent left it.
- Prefer stable change IDs (letters such as `nmwwolux`) over changing hexadecimal commit IDs.
- After every history mutation, verify with `jj st`, `jj log`, and the relevant `jj diff`/`jj show`.
- If syntax or behavior is uncertain, use `jj help` instead of guessing; the integrated help matches the active jj version.
- If a mutation has an unexpected result, stop and inspect `jj op log`. Prefer an explicit `jj op revert <op-id>` or `jj op restore <op-id>` over the implicit target selected by `jj undo`.

## Prefer jj operations over manual reversal

When undoing work, inspect `jj log` and `jj show` **before** editing source files. Use the smallest suitable jj operation instead of re-editing each affected file:

- If one mutable change contains exactly the work to discard, `jj abandon <change-id>` removes that change and rebases its descendants. This is cleaner than manually reversing its hunks and creating a redundant counter-change. Inspect descendants, bookmarks, and whether the change was published first; verify the rebased result and resolve any conflicts.
- If only part of a change should be undone, keep the rest: use a targeted `jj restore --from <revision> <path>` when restoring a whole file is safe, or make a minimal source edit when neither a whole change nor a whole file matches the intent. Do not abandon a mixed-purpose change just to avoid a small edit.
- For other history work, prefer the matching native operation (`jj squash`, `jj rebase`, `jj split`) over manually reconstructing changes. Check `jj help <command>` when uncertain.

Example: to revert a dedicated lockscreen-switch commit while keeping later unrelated DPMS work, inspect both commits, then `jj abandon <lockscreen-change-id>` and verify the resulting settings. Later commits can reintroduce the same behavior, so check the final configuration; handle only those residual settings separately. Never abandon unrelated or published history without explicit approval.

## Built-in documentation

Prefer jj's integrated, version-correct help over remembered syntax or web examples:

```bash
jj help                         # command list, global options, short descriptions
jj help <command>               # usage, arguments, options, behavior, and examples
jj help <command> <subcommand>  # nested help, e.g. `jj help git push`
jj help -k <keyword>            # conceptual and language reference
```

Use command help before running an unfamiliar command or when flags may have changed. `jj <command> --help` is equivalent, but `jj help ...` composes naturally for nested subcommands.

Keyword topics:

| Keyword | Covers |
|---|---|
| `bookmarks` | Bookmark semantics, remotes, tracking, and Git branch mapping |
| `config` | Configuration files, scopes, precedence, values, and settings |
| `filesets` | Selecting files with patterns, operators, functions, and quoting |
| `glossary` | Canonical jj terminology |
| `revsets` | Selecting revisions with symbols, operators, functions, and patterns |
| `templates` | Customizing command output with `-T`/`--template` |

For example, run `jj help -k revsets`. Run `jj help --help` to list all supported keyword values.

## Mental model

- The working copy is a mutable commit named `@`. jj snapshots file edits at the start of most jj commands; there is no staging area.
- `jj new` creates a new empty child commit. After completing and reviewing a described change, use it as a boundary so the completed content is in `@-` and future edits land in a clean `@`.
- `jj commit -m ...` is equivalent to describing the current commit and then running `jj new`; completed content is then in `@-`.
- Bookmarks are named pointers, not current branches. They follow rewrites of the change they point to but do not advance to newly created child changes.
- Conflicts are stored in commits. A rebase may finish successfully while leaving conflicted commits.
- Rewrites preserve the change ID and replace the commit ID. The operation log makes repo-level recovery possible.

## Required preflight

Run from the repository, before making edits:

```bash
jj root
jj st
jj log -r '@ | @-' --no-graph
jj diff
```

Classify `@` before touching files:

| State of `@` | Action |
|---|---|
| Empty and undescribed | Safe starting point; describe it for this task. |
| Empty but described | It may reserve another task. Continue only if its description matches; otherwise `jj new`. |
| Non-empty | Inspect the full diff and description. Continue only when it belongs to this task; otherwise preserve it and `jj new`. |
| Conflicted | Resolve or deliberately work above it; never silently treat it as clean. |

When existing work is ambiguous or unrelated, preserve it in place and start a fresh `@` with `jj new`. Never squash, abandon, restore, or redescribe existing work merely to obtain a clean state.

If `@` has uncommitted work from another task or `jj log` shows concurrent activity in the same repo, check live peer sessions via `intercom` (`list` / `inbox`) before mutating `@` or shared files, and align change/file ownership (or isolate in a separate `jj workspace`) instead of racing on `@`.

## Blessed coding workflow: describe first, close with new

Use one workflow consistently:

```bash
# After preflight confirms @ is safe for this task
jj describe -m "<description>"

# Edit files and run project checks

# Review the completed change while it is still @
jj st
jj diff
jj log -r '@ | @-' --no-graph

# Refine the description to match the finished change; add context when useful.
# Bash's $'...' quoting produces real newlines, not literal \n characters.
jj describe -m $'<final description>\n\n<optional context>'
jj st
jj log -r '@ | @-' --no-graph
jj show @

# Only after checks and review pass, close it by moving to a clean child
jj new
jj st
jj log -r '@ | @-' --no-graph
jj show @-
```

- Keep one logical change in `@`.
- Review the complete diff before closing the change; do not use `jj new` to hide unfinished or unchecked work.
- End the task with the completed, described change at `@-` and a new empty, undescribed `@` for future edits.
- If the user explicitly requests `jj commit`, use `jj commit -m ...` instead of the separate `jj describe` and final `jj new`. Do not move bookmarks without inspecting them.

## Native workspaces for parallel agents

Use one native jj workspace per worker, never Git worktrees or a shared checkout.
Files and `@` are isolated; history, bookmarks, and the operation log are **shared**. Bookmarks are optional shared pointers, not workspace-local branches.

### Coordinator: inspect the base, then create

Run the full required preflight in the invoking workspace. Inspect `jj show <base>`
and its graph before choosing an explicit stable base change ID. Pick an unused
absolute path **outside** the source tree and a unique workspace name; check
`jj workspace list` and the filesystem before creating it.

```bash
jj workspace add /tmp/project-worker-unique --name worker-unique --revision <base>
cd /tmp/project-worker-unique
# Repeat full preflight here before describing; classify @ as safe for this task.
jj root
jj st
jj log -r '@ | @-' --no-graph
jj diff
jj describe -m "Added <task scope>"
```

`--revision <base>` creates a **new child** of that base, not a checkout of it.
Omitting it branches off the invoking `@`'s parent(s), not the invoking `@`.
After describing, verify status, graph, and diff as in the standard protocol.
Give each worker its exact path, name, base, scope, and no-integration boundary.

### Worker completion and coordinator integration

Use the blessed describe/check/new workflow inside the assigned workspace only.
Hand off the completed **`@-` change ID**, commit ID, checks, and recovery path;
the worker's new empty `@` is not the deliverable. Cross-workspace inspection:

```bash
jj log -r 'working_copies()'
jj log -r 'worker-unique@ | worker-unique@-' --no-graph
jj show <completed-change-id>
```

Only the coordinator integrates, after approval naming exact source/destination
change IDs and the operation. Follow the safe mutation pattern below, inspecting
both diffs, graph, bookmarks, and conflicts; never rewrite another worker's `@`
or move shared bookmarks incidentally. Reinspect after every approved mutation.

### Recovery, retention, and the interactive wrapper

If stale, run `jj workspace update-stale` in the affected workspace, then repeat
preflight and inspect divergence. `jj op restore` changes shared repository state
and can affect **every** workspace; it is not a worker-local reset.
Before an approved `jj workspace forget <explicit-name>`, snapshot with `jj st`
and inspect `jj diff` **in that workspace**; record completed IDs and preserve
ignored/untracked artifacts separately. Bare `forget` targets the **current**
workspace (including `default` if current). Forget keeps files; never auto-delete.

`piw` is an optional **user-interactive** wrapper: it snapshots the caller,
branches with `--revision "$invoking_change"`, offers interactive integration,
then forgets **and guardedly deletes** its temporary workspace. Agents must never
recursively invoke `piw`. See [details](references/workspaces.md) and [workflow](references/workflow-new-workspace.md).

## Stack cleanup recommendations

Before the final response, inspect the nearby mutable history. If adjacent commits would be clearer as one logical review unit, suggest a cleanup plan; do not perform it without approval.

Good squash candidates include fixups, tests or documentation inseparable from an implementation, and successive commits editing the same behavior. Keep commits separate when they are independently reviewable or revertible, even if they are small.

A recommendation must include:

- The shortened, unambiguous source and destination change IDs (as rendered by `change_id.short()`) with their current descriptions.
- Why they belong together.
- The proposed combined description.
- An explicit statement that no rewrite has happened yet.

Treat direct approval such as “do it” as authorization for exactly the proposed cleanup. Then re-run preflight, inspect every affected commit's full diff and graph relationship, confirm they are mutable, and apply the plan with explicit change IDs and non-interactive messages. For example:

```bash
jj squash --from '<source1> | <source2>' --into <destination> \
  -m "<combined description>"
# For description-only cleanup:
jj describe -r <change-id> -m "<new description>"
```

Afterward, verify status, graph, destination diff, descriptions, bookmarks, and conflicts. If the result differs from the approved plan, stop and inspect `jj op log`.

## Safe mutation pattern

For any rewrite or destructive-looking operation:

1. Inspect `jj st`, `jj log`, and `jj show <change-id>`/`jj diff`.
2. State exactly which change(s) will move and where.
3. Use explicit revisions and non-interactive flags.
4. Verify graph, status, diff, bookmarks, and conflicts afterward.

Examples:

```bash
jj split path/to/file -m "<first description>"
jj squash --from <source> --into <destination> \
  -m "<resulting description>"
jj rebase -s <source> -d <destination>
jj restore --from <revision> path/to/file
jj abandon <change-id>
```

Do not use a bare `jj squash` when both descriptions may be non-empty; it can request message editing or produce the wrong description. Do not use a destination bookmark as shorthand until `jj log` proves which commit it resolves to.

## Splitting and hunk-level work

For whole-file splits, use native `jj split path/to/file -m "<first description>"`.
When available, prefer `jj-hunk-tool` for non-interactive hunk selection: inspect
with `jj-hunk-tool hunks -r <revision>`, then run
`jj-hunk-tool split <hunk-id>... -r <revision> -m "<first description>"`.
It supports line ranges such as `<hunk-id>:1-3,7-9`. Check its installed help
before unfamiliar operations; do not assume this optional tool is installed.

`jj-hunk-tool` also provides `squash` to move selected hunks into another
revision, `restore` to undo them, `patch` to print them, and `absorb` to route
them into ancestors that last modified the overlapping lines. For plain fixups,
native `jj absorb` is often enough: inspect the source and candidate ancestors,
then use `jj absorb --from <source> --into '<destination-revset>'`. Unroutable
changes stay in the source revision; an empty, undescribed source may be
abandoned. Verify status, graph, affected diffs, bookmarks, and conflicts after
every rewrite. These tools do not bypass the approval rules for stack cleanup.

### Splitting with a constructed intermediate state

Hunk selection partitions existing changed lines. If the split needs content
absent from both the parent and final states—such as overlapping same-line edits
or a transitional implementation—construct that intermediate state and recover
the combined state from the change's evolution log. Use only for an inspected,
mutable change dedicated to A and B; split unrelated work out first.

```bash
# Snapshot the original combined state before editing it.
jj st
jj show @

# Edit into the intermediate state containing only change A; check it.
jj diff
jj describe -m "<change A description>"
jj st
jj log -r '@ | @-' --no-graph
jj show @
jj new
jj st
jj log -r '@ | @-' --no-graph
jj show @-

# Inspect the older incarnation containing both A and B.
jj evolog -r @-
jj show <combined-state-commit-id>

# Restore only the affected path(s); this reapplies B above A.
jj restore --from <combined-state-commit-id> path/to/file
jj st
jj log -r '@ | @-' --no-graph
jj diff

# Run checks for B, review, and close it using the blessed workflow.
jj describe -m "<change B description>"
jj st
jj log -r '@ | @-' --no-graph
jj show @
jj new
jj st
jj log -r 'ancestors(@, 4)'
jj show @-
```

Use the hexadecimal commit ID from `jj evolog` here: historical incarnations
share the same change ID. Confirm with `jj show` that the selected incarnation
contains the intended combined state before restoring. Restore every affected
path needed for B, but not unrelated paths. Check the intermediate A state and
the final A+B state, and verify bookmarks and conflicts as usual.

## Push gate

Only after the user explicitly says **push**:

```bash
jj st
jj bookmark list --all
jj log -r '<bookmark> | present(<bookmark>@origin)' --no-graph
jj show <bookmark>
jj git push -b <bookmark>
```

Push one named bookmark; never use bare `jj git push` or `--all`. Never move or push `main`/the default branch unless the user explicitly names that exact target.

## Conflicts and recovery

- Resolve conflicts by editing markers directly, then verify with `jj st` and `jj log -r 'conflicts()'`.
- For an unexpected mutation, inspect `jj op log` and the relevant historical state with `jj --at-op=<op-id> log` before recovering.
- Use `jj op revert <op-id>` to invert one specific operation while preserving later operations. Revert additional explicitly selected operations separately if needed.
- Use `jj op restore <op-id>` to return the repository to that operation's state, intentionally discarding the effects of all later operations.
- Avoid `jj undo`: its implicit “last operation” target is less precise than either explicit recovery command.
- For a stale workspace, run `jj workspace update-stale`, then inspect for divergence.
- Never use raw Git as a recovery fallback.
