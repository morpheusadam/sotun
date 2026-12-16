# Fusion vocabulary and mapper (F5)

`sotun fusion map <repo>` analyzes a repository, then places every entity on a **concept** of the
domain vocabulary with a confidence 0..1. Entities it cannot place become **proposals**. Approving a
proposal adds the entity name as a synonym to the pack file, so the next repo maps it by itself.

## Packs
JSON, one file per domain. Seeds ship in `crates/sotun-fusion/packs/` (accounting 17 concepts,
gold 7, trading 5). The live copy sits next to `fusion.db` (`packs/`, or `SOTUN_FUSION_PACKS` /
`--packs`); missing seeds are copied in on first use and approvals rewrite the live file.

```json
{ "domain": "accounting", "version": 1, "concepts": [ {
  "name": "Invoice", "definition": "...",
  "aliases": { "en": ["sales invoice"], "fa": ["فاکتور"] },
  "fields": ["number", "total", "date_due"], "related": ["Customer", "Payment"] } ] }
```

## Score
1. Words of the entity and of each concept name or synonym: camelCase/snake_case split, lower-case,
   plurals cut, noise words (View, Abstract, Base, Model, Csv...) dropped, Persian ye/kaf folded,
   `ها` dropped.
2. Similarity: identical word sets = 1.0; else the better of word overlap (Dice) and character
   trigram overlap (x0.9), never above 0.89. Synonyms count x0.95.
3. Bonus +0.15 x (share of the concept's typical fields, max 3, that the entity has).
4. Borderline (<0.75) entities related to an already mapped entity whose concept lists the
   candidate in `related` gain +0.1.
5. >= 0.75 mapped (also reports field matches); 0.4..0.75 proposal with the nearest concept as
   suggestion; below that a proposal without suggestion.

## Commands
- `sotun fusion map <repo> [--domain d] [--packs dir]`: result, stored in `mapping` / `proposal`.
- `sotun fusion vocab list`: packs, concepts, synonym counts.
- `sotun fusion vocab approve <map_id> <Entity> [--concept C] [--domain d] [--create]`: mapping
  becomes `approved` (confidence 1.0); the name is added to the pack file; `--create` adds a new
  concept (and a new domain pack).
- `sotun fusion vocab reject <map_id> <Entity>`: later maps leave it unmapped.

## Gate results (2026-12-16)
django-hordak (accounting A) 6 of 8 entities mapped = 75% (LegView and TransactionView count via
noise stripping; the two CSV-import tables stay proposals). django-accounting 7 of 10 = 70%.
KianmehrGold: only `BaseModel` found, 0%. Map step takes 0.4 to 0.8 s per repo.
Known gap: the Python analyzer does not see hordak's `Account` (MPTT model), so it never reaches
the mapper.
