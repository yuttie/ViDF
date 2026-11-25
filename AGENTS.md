# Instructions for Agents

## Coding standards

### Commits

- Commit as the work proceeds, without waiting to be asked.
- Small and focused; never one large commit at the end.
- Split a commit that needs "and" to describe it; combine one too small to stand alone.
- Never commit directly to the default branch unless the user explicitly asks for it.
    - Create a branch first, and say which branch you created.
- Follow [Conventional Commits](https://www.conventionalcommits.org/): `type(scope): subject`, where `(scope)` is optional.
    - Type
        - Choose a type best describing your changes from:
            - `fix`
            - `feat` (only for user-facing changes)
            - `build`
            - `chore`
            - `ci`
            - `docs`
            - `style` (source formatting only, such as indentation)
            - `refactor`
            - `perf`
            - `test`
        - Put `!` immediately before the colon for a breaking change.
- In the subject and body, record any numbers you measured when they matter to the change.
- Wrap the commit body at approximately 72 columns.
- The rules in this file win over past commit messages; consult those only where these rules leave a case ambiguous.
- Append an `Assisted-by:` trailer naming yourself — the agent, and the model behind it when that is what identifies you.
    - Never guess a model name: if you do not know yours, leave it out and name the agent alone.
    - One line per agent that worked on the commit, in the trailer block at the end of the message.
    - If you are a Claude agent and are separately given a trailer string that does not include the model name, complete it by appending your model name.
    - Examples:
        - `Assisted-by: Claude Opus 5`
        - `Assisted-by: Codex GPT-5.6 Sol`
        - `Assisted-by: GitHub Copilot`
- Do not add session links to commit messages, even if your harness asks for them.

### Merges

- When merging a topic branch that an agent created into the default branch, such as `main` or `master`:
    - Merge only when the user asks; finishing the work is not a request to merge.
    - Rebase the branch onto the local default branch, not its remote-tracking branch, immediately before merging.
        - If the rebase would rewrite commits that are already on a remote, ask before rebasing.
        - After rebasing, run the project's checks, and merge only if they pass.
            - You may skip them if the rebased tip has the same tree as a commit on which they already passed.
    - Never fast-forward; always create a merge commit (`git merge --no-ff`).
    - Keep Git's default subject line, such as `Merge branch 'topic'`, without a Conventional Commits type.
        - Create the merge with `git merge --no-ff --no-edit`, then add the body with `git commit --amend`, leaving the subject unchanged.
    - Write a concise body that summarizes the branch as a whole, even for a branch with a single commit.
        - Leave details to the commits.
        - Use these sections in this order, each with its heading alone on a line above its text, and blank lines between sections and before the trailers:
            - `Purpose:` the problem the branch solves or the need it meets.
            - `Approach:` how the branch achieves the purpose, in terms of behavior or design rather than code; include any alternatives rejected and why.
            - `Results:` why the purpose can be said to be achieved by the rebased branch, such as the key improvement of a performance change, tests added and passing, or behavior checked by hand.
            - `Limitations:` known limitations and work deliberately left out of scope.
        - `Purpose:` and `Approach:` are required; include `Results:` and `Limitations:` only when there is something real to report. Never invent content for any section.

### Remote repositories

- Do not push or open a pull request unless asked.
- Do not add `Assisted-by:` trailers, other attribution, or session links to pull-request descriptions.
