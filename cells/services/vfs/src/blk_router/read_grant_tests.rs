//! `OP_READ_GRANT` through the router: multi-sector reads, failed reads, and
//! the read Grant across provider changes.

use super::tests::{route, two_disks, Fake, NVME};
use super::DeviceRef;
use types::block_wire::{BlockOutcome, MAX_GRANT_SECTORS, OP_READ_GRANT, SECTOR_SIZE};

const NVME_DEV: DeviceRef = DeviceRef::Device(1);
const NVME_TID: usize = 9;

fn sector(fill: u8) -> [u8; SECTOR_SIZE] {
    [fill; SECTOR_SIZE]
}

/// The one read Grant's id and the tid it is shared with.
fn only_grant(fake: &Fake) -> (usize, Option<usize>) {
    assert_eq!(fake.grants.len(), 1, "one read Grant");
    let (&id, (_, shared_with)) = fake.grants.iter().next().unwrap();
    (id, *shared_with)
}

#[test]
fn a_serving_provider_moves_up_to_a_grant_of_sectors_per_request() {
    let (mut fake, mut router) = two_disks();
    let medium = fake.media.entry(NVME_TID).or_default();
    for lba in 100..100 + 200 {
        medium.insert(lba, sector(lba as u8));
    }
    fake.ops.clear();

    let mut buf = alloc::vec![0u8; 200 * SECTOR_SIZE];
    assert!(router.read_sectors(&mut fake, NVME_DEV, 100, &mut buf));

    assert_eq!(MAX_GRANT_SECTORS, 128);
    assert_eq!(fake.ops, [OP_READ_GRANT; 2], "128 + 72 sectors");
    for (k, got) in buf.as_chunks::<SECTOR_SIZE>().0.iter().enumerate() {
        assert_eq!(*got, sector((100 + k) as u8), "sector {}", 100 + k);
    }
    assert_eq!(
        only_grant(&fake).1,
        Some(NVME_TID),
        "shared with the provider"
    );
}

#[test]
fn a_failed_grant_read_is_a_failure_and_copies_nothing() {
    let (mut fake, mut router) = two_disks();
    let mut buf = alloc::vec![0u8; 2 * SECTOR_SIZE];
    assert!(router.read_sectors(&mut fake, NVME_DEV, 0, &mut buf));

    for outcome in [BlockOutcome::Indeterminate, BlockOutcome::NotIssued] {
        fake.read_grant_outcome = Some(outcome);
        let mut buf = alloc::vec![0xEEu8; 2 * SECTOR_SIZE];
        assert!(!router.read_sectors(&mut fake, NVME_DEV, 0, &mut buf));
        assert!(buf.iter().all(|&b| b == 0xEE), "no Grant bytes copied");
    }
}

#[test]
fn a_restarted_provider_is_shared_the_same_grant() {
    let (mut fake, mut router) = two_disks();
    let mut buf = alloc::vec![0u8; 2 * SECTOR_SIZE];
    assert!(router.read_sectors(&mut fake, NVME_DEV, 0, &mut buf));
    let (grant, _) = only_grant(&fake);

    fake.routes[1] = route(1, NVME, 11, 110);
    fake.media.entry(11).or_default().insert(5, sector(0x5A));
    // The first request still goes to the dead tid and re-resolves the route.
    assert!(!router.read_sectors(&mut fake, NVME_DEV, 5, &mut buf));
    assert!(router.read_sectors(&mut fake, NVME_DEV, 5, &mut buf));
    assert_eq!(buf[..SECTOR_SIZE], sector(0x5A));
    assert_eq!(only_grant(&fake), (grant, Some(11)));
}

#[test]
fn an_unanswered_read_retires_the_grant_and_the_next_read_uses_a_fresh_one() {
    let (mut fake, mut router) = two_disks();
    let mut buf = alloc::vec![0u8; 2 * SECTOR_SIZE];
    assert!(router.read_sectors(&mut fake, NVME_DEV, 0, &mut buf));
    let (retired, _) = only_grant(&fake);

    fake.frozen = Some((NVME_TID, true));
    assert!(!router.read_sectors(&mut fake, NVME_DEV, 0, &mut buf));
    assert!(fake.logged("read Grant"), "the retirement is logged");

    // The route now names a live replacement, which clears the stall.
    fake.frozen = None;
    fake.routes[1] = route(1, NVME, 11, 110);
    assert!(router.read_sectors(&mut fake, NVME_DEV, 0, &mut buf));
    assert_eq!(fake.grants.len(), 2, "the retired Grant is never reused");
    assert_eq!(fake.grants[&retired].1, Some(NVME_TID), "nor re-shared");
}

#[test]
fn a_partial_sector_buffer_is_refused_before_any_request() {
    let (mut fake, mut router) = two_disks();
    fake.ops.clear();
    let mut buf = alloc::vec![0u8; SECTOR_SIZE + 1];
    assert!(!router.read_sectors(&mut fake, NVME_DEV, 0, &mut buf));
    assert!(fake.ops.is_empty());
}
