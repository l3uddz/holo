## Context

`holo docker up` and `down` run per stack through `each` in `crates/holo-docker/src/lib.rs`. A stack folder may be a git work tree, or a folder inside one, and several stacks may share one repository. holo drives external programs as subprocesses and keeps stdout for command results.

## Decisions

**D1. Module.** A new module `crates/holo-docker/src/git.rs` owns the offer. `lib.rs` calls it once, after `each` succeeds for `Up` or `Down`, with the roots of the stacks the command acted on. A failed command offers nothing.

**D2. Finding repositories.** For each stack root, `git -C <root> rev-parse --show-toplevel` gives the repository. holo deduplicates them and keeps the order of the stacks. If `git` is missing, or the folder is not in a work tree, holo skips it with a `debug!` line.

**D3. Changes.** `git -C <top> status --porcelain=v1 -z --untracked-files=all` lists the changes. holo drops every path whose file name starts with `.compose.auto` and ends in `.yml`, holo's generated files, so they are never offered, whether or not `.gitignore` covers them. An untracked path whose file name is `.env` goes into a separate list. If nothing is left, holo says nothing.

**D4. Terminal.** holo asks only when stdin and stderr are both terminals. Prompts go to stderr, answers come from one line of stdin, and only `y` or `yes` (any case) means yes. Without a terminal, holo logs `note!` lines: the number of changed files in the repository, and the commands `git -C <top> add -A`, `git -C <top> commit` and `git -C <top> push`. holo never runs git in that case.

**D5. The questions.** For each repository, holo lists the files as `detail!` lines, then:

1. When there are untracked `.env` files: `<n> untracked .env file(s) may hold secrets. Commit them too? Say yes only for a private repository. [y/N]`.
2. `Commit <n> changed files in <top>? [y/N]`.
3. After a successful commit, when `git rev-parse --abbrev-ref --symbolic-full-name @{u}` names an upstream: `Push to <upstream>? [y/N]`.

**D6. The commit.** holo runs `git -C <top> add -A -- <paths>` and then `git -C <top> commit -m <message> -- <paths>`, with exactly the offered paths, so other staged changes stay out of the commit. Deleted files are part of the paths. The message is `chore(<stack>): update stack files after holo docker <up|down>`, with the stack name when the repository holds one acted-on stack, and `chore(stacks): …` when it holds several.

**D7. Errors.** A git failure, such as a commit hook or a rejected push, is a `warn!` with git's message, and the command keeps its exit code 0. git's own output goes to stderr. `git push` and `git commit` inherit the terminal, so credential prompts, signing and editors work.

**D8. Signals.** The offer runs after the deploy steps finished. A Ctrl-C at a prompt ends holo as any other interrupt does; nothing is committed half-way, because each git command is atomic.

**D9. Secrets.** holo never reads file contents. It logs only paths, never values. `.env` files that git already tracks are part of the normal list, because the user chose to track them.

## Risks

- A repository with many unrelated changes offers all of them. The list shows them before the question, and the default answer is no.
- Tests cannot drive a real terminal. The question logic takes an `ask` function, so unit tests answer it, and the end-to-end tests cover the no-terminal path with a real `git` in a temporary repository.
