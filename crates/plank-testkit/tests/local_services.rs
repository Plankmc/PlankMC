//! A throwaway Paper that needs no internet: Mojang's services come from the test itself, and
//! Paper does not look for a newer build of itself.
//!
//! Without a way to either of them Paper logs failures, and the tests that allow none in
//! Paper's log would stop for a reason outside the world under test.

#![allow(
    clippy::expect_used,
    reason = "a test without its services cannot go on"
)]

use std::net::{Ipv4Addr, SocketAddr};

use plank_testkit::auth_server::{FakeMode, FakeServices};
use plank_testkit::paper::PaperProps;

/// Switches off Paper's version check at startup, which asks its download service and logs an
/// exception when there is no answer. Paper only looks whether the property is there.
const NO_VERSION_CHECK: &str = "paper.disableStartupVersionCheck";

/// `props` with the services on the host's loopback. Bind the services before the container, so
/// that they outlive it.
pub(crate) fn with_local_services(props: PaperProps) -> (PaperProps, FakeServices) {
    let bind = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
    let services = FakeServices::start(bind, FakeMode::Online).expect("starting the services");
    let props = props
        .with_discovery(&services.discovery_url())
        .with_jvm_prop(NO_VERSION_CHECK, "true");
    (props, services)
}
