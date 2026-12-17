//! Mojang's services for a throwaway Paper, served by the test itself.
//!
//! Without a way to the real ones Paper logs `Failed to connect`, and the tests that allow no
//! failure in Paper's log would stop for a reason outside the world under test.

use std::net::{Ipv4Addr, SocketAddr};

use plank_testkit::auth_server::{FakeMode, FakeServices};
use plank_testkit::paper::PaperProps;

/// `props` with the services on the host's loopback. Bind the services before the container, so
/// that they outlive it.
pub(crate) fn with_local_services(props: PaperProps) -> (PaperProps, FakeServices) {
    let bind = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
    let services = FakeServices::start(bind, FakeMode::Online).expect("starting the services");
    (props.with_discovery(&services.discovery_url()), services)
}
