use std::net::IpAddr;
use std::time::Duration;

use iroh::EndpointAddr;
use tokio::time::Instant;

use crate::contribution::public_addresses;

#[cfg(not(test))]
const STEADY: Duration = Duration::from_secs(600);
#[cfg(test)]
pub(crate) const STEADY: Duration = Duration::from_secs(2);

pub(crate) fn known(addr: &EndpointAddr) -> bool {
    let mut addresses = public_addresses(addr).peekable();
    addresses.peek().is_some() && addresses.all(listed)
}

fn listed(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => within(include_bytes!("../data-centres/ipv4.bin"), ip.octets()),
        IpAddr::V6(ip) => {
            let network = (u128::from(ip) >> 64) as u64;
            within(
                include_bytes!("../data-centres/ipv6.bin"),
                network.to_be_bytes(),
            )
        }
    }
}

fn within<const N: usize>(table: &[u8], address: [u8; N]) -> bool {
    let (bounds, _) = table.as_chunks::<N>();
    bounds.partition_point(|bound| *bound <= address) % 2 == 1
}

pub(crate) fn clears_at(
    reported: bool,
    found: bool,
    due: Option<Instant>,
    now: Instant,
) -> Option<Instant> {
    (reported && !found).then(|| due.unwrap_or(now + STEADY))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(ips: &[&str]) -> EndpointAddr {
        ips.iter().fold(
            EndpointAddr::new(iroh::SecretKey::generate().public())
                .with_relay_url("https://relay.example.org".parse().unwrap()),
            |addr, ip| addr.with_ip_addr((ip.parse::<IpAddr>().unwrap(), 1234).into()),
        )
    }

    #[test]
    fn a_data_centre_is_known_only_when_every_public_address_belongs_to_one() {
        let amazon = "3.5.140.1";
        let hetzner = "2a01:4f8::1";
        for (ips, expected) in [
            (vec![], false),
            (vec!["192.168.1.5"], false),
            (vec![amazon], true),
            (vec![hetzner], true),
            (vec![amazon, "192.168.1.5"], true),
            (vec![amazon, hetzner], true),
            (vec!["73.0.0.1"], false),
            (vec![amazon, "2601::1"], false),
            (vec!["73.0.0.1", hetzner], false),
            (vec!["::ffff:3.5.140.1"], true),
            (vec!["::ffff:3.5.140.1", hetzner], true),
            (vec!["::ffff:73.0.0.1", hetzner], false),
            (vec!["::ffff:192.168.1.5", hetzner], true),
        ] {
            assert_eq!(known(&address(&ips)), expected, "{ips:?}");
        }
    }

    #[test]
    fn a_range_holds_its_first_and_last_address_and_nothing_beside_them() {
        let table = [10, 0, 20, 0, 30, 0, 40, 0];
        for (address, expected) in [
            ([9, 255], false),
            ([10, 0], true),
            ([19, 255], true),
            ([20, 0], false),
            ([30, 0], true),
            ([40, 0], false),
            ([255, 255], false),
        ] {
            assert_eq!(within(&table, address), expected, "{address:?}");
        }
    }

    #[test]
    fn every_bound_in_the_shipped_tables_comes_after_the_one_before() {
        fn check<const N: usize>(table: &[u8]) {
            let (bounds, rest) = table.as_chunks::<N>();
            assert!(rest.is_empty() && bounds.len() > 1000 && bounds.len().is_multiple_of(2));
            assert!(bounds.is_sorted_by(|a, b| a < b));
        }
        check::<4>(include_bytes!("../data-centres/ipv4.bin"));
        check::<8>(include_bytes!("../data-centres/ipv6.bin"));
    }

    #[test]
    fn an_address_that_comes_and_goes_keeps_the_same_deadline_until_it_settles() {
        let start = Instant::now();
        let later = start + STEADY / 2;
        assert_eq!(clears_at(false, false, None, start), None);
        assert_eq!(clears_at(true, true, None, start), None);
        let due = clears_at(true, false, None, start);
        assert_eq!(due, Some(start + STEADY));
        assert_eq!(clears_at(true, false, due, later), due);
        assert_eq!(clears_at(true, true, due, later), None);
        assert_eq!(clears_at(true, false, None, later), Some(later + STEADY));
    }
}
