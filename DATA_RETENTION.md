# Data Retention & On-Chain Confidentiality

## Public ledger visibility

All contract storage is publicly readable through RPC `getLedgerEntries`. The `get_record` consent check only gates contract-level access; it does **not** protect data that is written to the ledger. Therefore:

- **Every non-encrypted field on `MedicalRecord` is public.** This includes `record_category`, `description_hash`, timestamps, and any other metadata stored alongside `encrypted_ref`.
- Clinical narrative (diagnoses, visit summaries, notes) must live **only** inside the encrypted payload referenced by `encrypted_ref`. Never place PHI in a plaintext field.
- `description_hash` is an optional `BytesN<32>` commitment to the description stored in the encrypted payload. It is a hash, not the text, and is safe to expose publicly.

## Migration note for `record_description`

Earlier versions of `MedicalRecord` stored a free-text `record_description: Option<String>` on-chain. That field has been removed in favor of `description_hash: Option<BytesN<32>>`.

- Existing records that already contain a plaintext `record_description` **cannot be scrubbed from ledger history** — ledger entries are immutable and remain readable via RPC.
- Going forward, records must not populate any plaintext description field. Integrators should move any clinical text into the encrypted payload and, if needed, store only `description_hash` on-chain.
- When updating a legacy record, clear the old description by writing a record that uses `description_hash` instead; the prior version snapshot will still retain the historical plaintext, so treat any previously written descriptions as already disclosed.

## Storage cost

Unbounded plaintext fields also inflate storage rent and read costs, since every `update_record` copies the field into a new `RecordVersion` snapshot. Keeping only fixed-size commitments (`BytesN<32>`) bounds per-version storage growth.
