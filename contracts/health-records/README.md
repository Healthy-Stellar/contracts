# Health Records Contract

## Public ledger data

All contract storage is publicly readable through RPC `getLedgerEntries`. The `get_record` consent check only gates contract-level access; it does **not** make stored data confidential.

Every non-encrypted field on `MedicalRecord` (including `record_category`, `description_hash`, timestamps, and version metadata) is public. Clinical narrative, diagnoses, and visit summaries must live inside the encrypted payload referenced by `encrypted_ref`.

## `record_description` removal (issue #1261)

The unbounded plaintext `record_description: Option<String>` field has been removed from `MedicalRecord`. It is replaced by `description_hash: Option<BytesN<32>>`, which commits to the description stored inside the encrypted payload without exposing the text on-chain.

### Migration note

Existing records that stored a plaintext `record_description` cannot be scrubbed from ledger history. Going forward, records should be created or updated with `description_hash` set and the actual description kept inside the encrypted payload. Any short public label, if needed, must be a bounded `Symbol` (≤ 32 chars) with no free text.
