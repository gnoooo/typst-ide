# Spelling dictionaries

Hunspell dictionaries used by the spell checker (`crates/core/src/spell.rs`).
They are embedded in the binary at build time.

| Folder | Language | Source | Licence |
| --- | --- | --- | --- |
| `fr/` | French | Grammalecte dictionaries 7.5 by Olivier R., through the npm package `dictionary-fr` 3.0.0 | MPL 2.0 |
| `en/` | English (US) | SCOWL by Kevin Atkinson, 2020.12.07, through the npm package `dictionary-en` 4.0.0 | MIT and BSD |

Each folder keeps the licence file of its dictionary (`LICENSE`).

To update a dictionary, replace its `.aff` and `.dic` files with the
`index.aff` and `index.dic` of the new npm package, then run the spell tests:

```bash
cargo test -p core --lib spell
```
