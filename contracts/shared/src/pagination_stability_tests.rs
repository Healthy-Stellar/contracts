/// Cursor-stability tests for the shared pagination module.
///
/// # Cursor strategy
///
/// The pagination module uses a **page-index / offset-based** strategy:
/// - Items are appended to fixed-size pages (≤ `MAX_PAGE_SIZE` items each).
/// - A cursor is a `u32` page index.  Callers advance by passing the returned
///   `next_page` value back as the `page` argument.
///
/// ## Stability under insertion
///
/// Because items are only ever *appended* (never inserted in the middle), a
/// cursor pointing to page N always returns the same items that were on page N
/// when it was first read, **provided no items have been deleted**.  New items
/// land on the current head page or a new page beyond it, so earlier pages are
/// immutable once full.
///
/// ## Stability under deletion
///
/// The current implementation does not support deletion of individual items
/// from a page.  Contracts that need logical deletion should mark items as
/// inactive in their own storage rather than removing them from the page index.
/// This preserves cursor stability.
///
/// ## Documented limitation
///
/// If the head page is not yet full when a cursor is issued, a concurrent
/// insertion onto that same page will cause the next read of that page to
/// return more items than the first read.  This is expected behaviour for an
/// append-only log and does not cause records to be *skipped* or *duplicated*
/// across pages.
///
/// Closes #399.
#[cfg(test)]
mod pagination_stability_tests {
    use crate::pagination::{get_paged, push_paged, PageResult, MAX_PAGE_SIZE};
    use soroban_sdk::{contract, contractimpl, contracttype, Address, Env, TryIntoVal};

    #[contracttype]
    #[derive(Clone)]
    enum TestKey {
        Page(u32),
        Head,
    }

    /// Minimal contract so tests can access storage through `as_contract`
    /// (storage is not accessible outside of a contract context).
    #[contract]
    struct DummyContract;

    #[contractimpl]
    impl DummyContract {
        pub fn noop() {}
    }

    fn push(env: &Env, contract: &Address, id: u64) {
        env.as_contract(contract, || push_paged(env, |p| TestKey::Page(p), || TestKey::Head, id));
    }

    fn get(env: &Env, contract: &Address, page: u32) -> PageResult {
        env.as_contract(contract, || {
            get_paged(env, |p| TestKey::Page(p), || TestKey::Head, page)
        })
    }

    // ── basic round-trip ─────────────────────────────────────────────────────

    #[test]
    fn empty_list_returns_empty_first_page() {
        let env = Env::default();
        let contract = env.register(DummyContract, ());
        let result = get(&env, &contract, 0);
        assert_eq!(result.ids.len(), 0);
        assert_eq!(result.has_more, false);
    }

    #[test]
    fn single_item_on_page_zero() {
        let env = Env::default();
        let contract = env.register(DummyContract, ());
        push(&env, &contract, 42);
        let result = get(&env, &contract, 0);
        assert_eq!(result.ids.len(), 1);
        let id: u64 = result.ids.get(0).unwrap().try_into_val(&env).unwrap();
        assert_eq!(id, 42);
        assert_eq!(result.has_more, false);
    }

    // ── cursor stability: insertion after cursor issued ───────────────────────

    #[test]
    fn items_inserted_after_full_page_do_not_affect_earlier_page() {
        let env = Env::default();
        let contract = env.register(DummyContract, ());

        // Fill page 0 completely.
        for i in 0..MAX_PAGE_SIZE {
            push(&env, &contract, i as u64);
        }

        // Read page 0 — it is now full and immutable.
        let page0_before = get(&env, &contract, 0);
        assert_eq!(page0_before.ids.len() as u32, MAX_PAGE_SIZE);
        // Nothing has been pushed onto page 1 yet (#1318).
        assert_eq!(page0_before.has_more, false);

        // Insert more items (they land on page 1).
        for i in MAX_PAGE_SIZE..MAX_PAGE_SIZE + 5 {
            push(&env, &contract, i as u64);
        }

        // Re-read page 0 — must be identical.
        let page0_after = get(&env, &contract, 0);
        assert_eq!(page0_before.ids, page0_after.ids,
            "page 0 must be immutable after it was filled");
        assert_eq!(page0_after.has_more, true);
    }

    #[test]
    fn new_items_appear_on_subsequent_pages_not_earlier_ones() {
        let env = Env::default();
        let contract = env.register(DummyContract, ());

        // Fill page 0.
        for i in 0..MAX_PAGE_SIZE {
            push(&env, &contract, i as u64);
        }

        // Add one item to page 1.
        push(&env, &contract, 999);

        let page1 = get(&env, &contract, 1);
        assert_eq!(page1.ids.len(), 1);
        let id: u64 = page1.ids.get(0).unwrap().try_into_val(&env).unwrap();
        assert_eq!(id, 999);
        assert_eq!(page1.has_more, false);
    }

    // ── no records skipped during concurrent insertion ────────────────────────

    #[test]
    fn full_scan_collects_all_items_despite_mid_scan_insertion() {
        let env = Env::default();
        let contract = env.register(DummyContract, ());

        // Insert enough items to fill two pages.
        let initial_count = MAX_PAGE_SIZE * 2;
        for i in 0..initial_count {
            push(&env, &contract, i as u64);
        }

        // Simulate a mid-scan insertion: read page 0, then insert, then read page 1.
        let page0 = get(&env, &contract, 0);
        assert_eq!(page0.ids.len() as u32, MAX_PAGE_SIZE);

        // Concurrent insertion lands on page 2 (pages 0 and 1 are full).
        push(&env, &contract, 9999);

        let page1 = get(&env, &contract, 1);
        assert_eq!(page1.ids.len() as u32, MAX_PAGE_SIZE);

        // The concurrent item is on page 2, not mixed into page 1.
        let page2 = get(&env, &contract, 2);
        assert_eq!(page2.ids.len(), 1);
        let id: u64 = page2.ids.get(0).unwrap().try_into_val(&env).unwrap();
        assert_eq!(id, 9999);

        // Collect all IDs into a fixed-size array (no_std compatible).
        // Max items = 2*MAX_PAGE_SIZE + 1 = 41; use 64 for safety.
        let mut all_ids = [0u64; 64];
        let mut count = 0usize;
        for id in page0.ids.iter() { all_ids[count] = id.try_into_val(&env).unwrap(); count += 1; }
        for id in page1.ids.iter() { all_ids[count] = id.try_into_val(&env).unwrap(); count += 1; }
        for id in page2.ids.iter() { all_ids[count] = id.try_into_val(&env).unwrap(); count += 1; }

        // No duplicates.
        for i in 0..count {
            for j in (i + 1)..count {
                assert_ne!(all_ids[i], all_ids[j], "duplicate ID {} detected", all_ids[i]);
            }
        }

        // All original items present.
        for i in 0..initial_count {
            let target = i as u64;
            assert!(
                all_ids[..count].iter().any(|&x| x == target),
                "item {i} was skipped during pagination"
            );
        }
    }

    // ── no records duplicated when head page receives concurrent insertion ────

    #[test]
    fn partial_head_page_insertion_does_not_duplicate_items() {
        let env = Env::default();
        let contract = env.register(DummyContract, ());

        push(&env, &contract, 1);
        push(&env, &contract, 2);
        push(&env, &contract, 3);

        let first_read = get(&env, &contract, 0);
        assert_eq!(first_read.ids.len(), 3);

        // Concurrent insertion onto the same head page.
        push(&env, &contract, 4);

        let second_read = get(&env, &contract, 0);
        assert_eq!(second_read.ids.len(), 4);

        // Check no duplicates.
        let mut ids = [0u64; 4];
        for (i, id) in second_read.ids.iter().enumerate() { ids[i] = id.try_into_val(&env).unwrap(); }
        for i in 0..4 {
            for j in (i + 1)..4 {
                assert_ne!(ids[i], ids[j], "duplicate ID on head page");
            }
        }
    }

    // ── next_page sentinel ────────────────────────────────────────────────────

    #[test]
    fn last_page_returns_no_next_page_sentinel() {
        let env = Env::default();
        let contract = env.register(DummyContract, ());
        push(&env, &contract, 1);
        let result = get(&env, &contract, 0);
        assert_eq!(result.has_more, false);
    }

    #[test]
    fn full_page_with_items_after_it_has_more() {
        let env = Env::default();
        let contract = env.register(DummyContract, ());
        for i in 0..MAX_PAGE_SIZE + 1 {
            push(&env, &contract, i as u64);
        }
        let result = get(&env, &contract, 0);
        assert_eq!(result.has_more, true);
    }

    /// `has_more` is true on every page before the last non-empty one, false on
    /// the last non-empty page, and false (with no items) beyond the end —
    /// including when the length is an exact multiple of `MAX_PAGE_SIZE` (#1318).
    #[test]
    fn has_more_is_false_on_last_non_empty_page_for_all_lengths() {
        for &count in [0u32, 1, 19, 20, 21, 40, 41].iter() {
            let env = Env::default();
            let contract = env.register(DummyContract, ());
            for i in 0..count {
                push(&env, &contract, i as u64);
            }

            // Index of the last page holding items (page 0 when the list is empty).
            let last_page = if count == 0 { 0 } else { (count - 1) / MAX_PAGE_SIZE };

            let mut seen = 0u32;
            for page in 0..=last_page {
                let result = get(&env, &contract, page);
                seen += result.ids.len();
                assert_eq!(
                    result.has_more,
                    page < last_page,
                    "count={} page={}: unexpected has_more",
                    count,
                    page
                );
            }
            assert_eq!(seen, count, "count={}: all items must be returned", count);

            let beyond = get(&env, &contract, last_page + 1);
            assert_eq!(beyond.ids.len(), 0, "count={}: page beyond end must be empty", count);
            assert_eq!(beyond.has_more, false, "count={}: page beyond end has no more", count);
        }
    }
}
