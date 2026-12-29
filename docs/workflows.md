# Working with several agents

One agent writes, others review, and you merge. aiparty keeps the order: a task with reviews isn't done until every
reviewer has passed the exact commit that was handed in.

## Start one

Press Alt+P, type `workflow` and press Enter. Then:

1. Choose a workflow with ↑↓, press Enter, and say what should be done. You can paste several lines.
2. Tab through the rest if you want to change it:
   - **Roles:** press Enter here (or `r` in the list of workflows) to choose who takes part. Space switches a role on or
     off, ←→ changes what it does (goes first, reviews, both, or goes last), and `w` makes it the one that writes the code.
     `m` opens the roles in Settings, to make a new one on the way.
   - **Writes / Reviews:** which agents to use. Another model for the review finds more.
   - **Checks:** a command such as `cargo test && cargo clippy` that must pass before a reviewer is asked. It runs in the
     worktree's top folder and is remembered for the workspace.
   - **Branch:** named after the task unless you type one.
3. Press Enter. The tabs open and start working. Follow them on the task board (Alt+E). An agent may first ask whether it
   can trust the new folder; Alt+N jumps to a tab that waits for you.
4. You are notified when all reviews passed. Look at the changes (Alt+G), then close the branch's tab (Alt+W) and choose
   *Merge*. That also closes the other tabs of the workflow.

All reviewers are asked at the same moment and work side by side; the task goes on once the last one has decided. One that
goes quiet for a minute without a verdict is reminded twice, and then you are told.

If the checks fail or a reviewer asks for changes, the work goes back to its author. After three rounds you are asked: on
the task board, `r` lets the author go on and `x` accepts the work as it is.

The new worktree starts from the last commit, so commit first what the agents need to see.

**Without git**, or in a repository that has no commits yet, the agents work right in the folder. Reviews and checks still
happen, but reviewers get no diff, there is nothing to merge or undo, and changes made during a review go unnoticed. Run
`git init` and make a first commit to get all of that. *Bake-off* always needs it.

## The workflows

| Workflow | What happens | Good for |
|---|---|---|
| Build and review | An implementer writes, `quality` and `security` review at the same time | Most changes |
| Quick review | An implementer writes, `quality` reviews | Small changes |
| Plan first | A planner writes a plan and waits for your approval, then build and review | Large or unclear changes |
| Test first | A tester commits failing tests, an implementer makes them pass, and the tester checks the tests weren't bent | Behaviour that is easy to state |
| Bake-off | Two agents solve it in separate worktrees and a judge compares them. Merge the one you prefer and delete the other. Close the judge's tab yourself | Hard problems with several good answers |

## Your own workflows

Add them to `~/.config/aiparty/config.toml` and restart aiparty. One with the name of a built-in workflow replaces it.

```toml
[[workflow]]
name = "Docs"
description = "Write docs, check them against the code"
author = "claude"        # agent profiles to preselect (optional)
reviewer = "codex"
checks = "make docs"     # optional
rounds = 2               # ask you after so many failed rounds (default 3)

[[workflow.step]]
role = "planner"
title = "Outline: {task}"
details = "Show the user an outline. Finish this task with it once they approve."

[[workflow.step]]
role = "implementer"
reviews = ["docs"]       # a role of your own, see below
```

Each step starts when the one before is done, and gets its result. Exactly one step writes the code: the one with
`reviews`, several `agents`, or the role `implementer` (or mark one with `writes = true`). `agents = ["author", "reviewer"]` has a step done twice, each in
its own worktree; the entries can also name agent profiles. In `details`, `{tabs}` stands for the tabs of the step before.

## By hand

The same pieces work without a workflow. Open a tab with *New branch* and the role `implementer` (Alt+T), and others with
the role `quality` or `security`. Then add a task from any tab, or ask an agent to:

```sh
aiparty task add "parse URLs with ports" --review quality,security --for "<implementer's tab>"
```

On the task board, `n` adds a task and `v` sets its reviews. A reviewer opened later is asked then.

## What makes it work

- **Few agents.** One reviewer catches most of what three would. Ask for `security` when a change touches untrusted input,
  access checks, secrets or dependencies.
- **Fresh reviewers.** A reviewer that has seen many rounds starts to agree with the author. A workflow opens new ones; when
  you work by hand, use *Restart tab with a new conversation* (Alt+P) for a new task.
- **Machines first.** Put the formatter, linter and tests in *Checks*, so no review is spent on work that doesn't build.
- **Small tasks.** A reviewer reads 200 changed lines well and 2000 badly.
- **Real read-only reviewers.** The instructions tell reviewers not to edit, but nothing stops them. If it matters, make an
  agent profile for them with restricted tools, for example `claude` with `--disallowedTools Edit Write NotebookEdit`.
  Commands run in its shell can still write files, so keep approval on for those.

## Your own roles

Open Settings → Roles (Alt+S, or *Manage roles* in the command palette). `n` makes a role, Enter edits the selected one, Ctrl+S saves, and `d`
deletes your role or resets a built-in one that you changed. Agents that already run keep the instructions they started
with; `t` sends them the new ones.

Roles are files, `~/.config/aiparty/roles/<name>.md`, in lower case. A file named like a built-in role replaces it.
The name then works as a tab's role and in `--review`. For example, `docs.md`:

```markdown
You review changes to the documentation. You don't edit files; you report.
- Read the work with `aiparty review show <number>`, and check every command and path against the code.
- Then run `aiparty review pass <number> "<notes>"` or `aiparty review changes <number> "<findings>"`.
```

