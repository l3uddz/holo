## Context

`rank` in `crates/holo-tui/src/palette.rs` ranks a match. Its last rank is a subsequence of the whole path.

## Decisions

- **`letters_match`** splits the path into words and tries each word as the start. `from_start` needs the first letter at the start of a word. `from` takes each later letter either later in the same word or at the start of a later word. It backtracks, which is cheap: paths have at most three short words.
- Spaces in the query are dropped for this rule only, so `d up` still finds `docker up`.

## Risks / Trade-offs

- Some loose queries no longer match, such as `kp` for `backup`. A user can type a part of the word instead.
- No secret is involved.
