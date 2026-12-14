//! The self-test that `angelfs test` runs in kernel memory, executed on the
//! host so its check count and result are visible in CI. The phases are
//! available separately so a failure names the phase.

#[test]
fn library_self_test_passes_on_a_fresh_ram_image() {
    let (checks, failures) = angelfs::selftest::run();
    println!("[angelfs] selftest {} checks, {} failures", checks, failures);
    assert_eq!(failures, 0, "self-test reported failures");
    assert!(checks >= 60, "self-test shrank unexpectedly: {} checks", checks);
}

#[test]
fn every_self_test_phase_passes_on_its_own() {
    let mut tally = angelfs::selftest::Tally::new();
    angelfs::selftest::run_files(&mut tally);
    assert_eq!(tally.failures, 0, "file phase: failed checks {:?}", tally.failing);
    assert!(tally.checks >= 40);

    let mut tally = angelfs::selftest::Tally::new();
    angelfs::selftest::run_crash(&mut tally);
    assert_eq!(tally.failures, 0, "crash phase: failed checks {:?}", tally.failing);
    assert!(tally.checks >= 5);

    let mut tally = angelfs::selftest::Tally::new();
    angelfs::selftest::run_malformed(&mut tally);
    assert_eq!(tally.failures, 0, "malformed phase: failed checks {:?}", tally.failing);
    assert!(tally.checks >= 10);
}
