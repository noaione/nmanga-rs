# agents

## project

`nmanga` is a Rust binary to help manage and process manga archival process.

- it's a port of `nao-manga-rls` a.k.a `nmanga` in Python.

## rules i was given

these are direct instructions from the maintainer. follow them literally.

- **commit as you go, never push.** commit your own work without asking, one
  topic per commit, but leave pushing to the maintainer.
- **no conventional commits.** the subject is `stuff: changed thing` or
  `stuff/specific: changed thing`, lowercase words, no type prefixes like `feat:`.
  no body unless the change needs an explanation.
- **no co-author.** no need for that, just commit as usual.
- **format with the project tools.** `cargo fmt --all` for Rust
- **licences.** this project is MPL-2.0, try to avoid code that might be GPL-licensed.

## rust conventions

- no `unsafe` outside the small bindings that read buffers.
- fix clippy findings instead of allowing them. `cargo clippy -- -D warnings` must stay clean.
- must run formatting before committing. `cargo fmt --all` must stay clean.

## docs

- `README.md` is for users, `docs/` holds the guides.
- verify code from the docs by running it.
- update `CHANGELOG.md` for anything a user can see.
  - write it for people who use nmanga, not for other agents. say what changed for them, not how it works
    inside. follow the style of 0.0.1.
  - one item for each area, such as `- **EPUB**: ...`. if there is more to say, put it in short sub-items, one
    sentence or two each, never a paragraph.
  - do not cut it down too far either. keep the names of options, limits, rough numbers such as "15 s and not
    50 s", and how to get the old behaviour back.
  - mark what stops working with `**Breaking**`, and say what to use instead.
  - use plain words, and no phrases that sound like AI wrote them.
- writing style: lowercase headings, direct sentences, list items end with a full
  stop or nothing, and comments explain why.

## pitfalls

not yet!
