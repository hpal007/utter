# Test fixtures

Input and expected output for `utter-core`'s logic, as JSON, run by
`tests/fixtures.rs` ([testing.md](../../../../reference/guides/testing.md),
"The fixture runner").

Each file covers one type. `about` says what its functions do; every other
key is one function, holding a list of cases:

```json
{ "name": "what the case shows", "input": ..., "expected": ... }
```

`input` is the function's one argument, or an object of named arguments.
`expected` is the exact result; `null` is none. Every function in a file has
a check in `tests/checks/`, listed in that module's `CHECKS`; a function
without one fails the test.

What does not fit a case stays in the Rust tests: settings persistence,
decoding, the dictionary's export file (described by
`formats/dictionary-export.schema.json` instead), constants such as the bias
budget's 40 terms, and checks on the prompt files' wording.
