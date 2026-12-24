use iroh::EndpointAddr;
use owc_control::reports::Connection;

const ENOUGH: u32 = 10;

pub(crate) fn of(active: &EndpointAddr) -> Option<Connection> {
    if active.ip_addrs().next().is_some() {
        Some(Connection::Direct)
    } else {
        active
            .relay_urls()
            .next()
            .is_some()
            .then_some(Connection::Relayed)
    }
}

#[derive(Default)]
pub(super) struct Checks {
    direct: u32,
    total: u32,
    last: Option<Connection>,
}

impl Checks {
    pub(super) fn add(&mut self, active: &[EndpointAddr]) {
        for connection in active.iter().filter_map(of) {
            self.direct += u32::from(connection == Connection::Direct);
            self.total += 1;
        }
    }

    pub(super) fn take(&mut self) -> Option<Connection> {
        if self.total >= ENOUGH {
            self.last = Some(if self.direct * 10 >= self.total * 9 {
                Connection::Direct
            } else if self.direct * 10 <= self.total {
                Connection::Relayed
            } else {
                Connection::Mixed
            });
            self.direct = 0;
            self.total = 0;
        }
        self.last
    }
}
