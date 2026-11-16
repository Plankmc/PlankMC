//! The texts of the admin lists: kick and refusal messages, ban reasons, expiry dates and the
//! textual form of addresses.

use std::net::IpAddr;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use plank_ports::BanInfo;
use plank_types::TextComponent;

/// Paper's whitelist refusal and kick text (`spigot.yml` `messages.whitelist`, default). It
/// replaces vanilla's `multiplayer.disconnect.not_whitelisted`.
pub const NOT_WHITELISTED: &str = "You are not whitelisted on this server!";

/// The refusal or kick of a player who is not whitelisted (Paper's literal).
pub fn not_whitelisted() -> TextComponent {
    TextComponent::text(NOT_WHITELISTED)
}

/// The kick of an online player who was just banned (`/ban`): vanilla's short message,
/// without the reason.
pub fn banned_kick() -> TextComponent {
    TextComponent::translatable("multiplayer.disconnect.banned", vec![])
}

/// The kick of online players whose address was just banned (`/ban-ip`).
pub fn ip_banned_kick() -> TextComponent {
    TextComponent::translatable("multiplayer.disconnect.ip_banned", vec![])
}

/// The refusal of a full server.
pub fn server_full() -> TextComponent {
    TextComponent::translatable("multiplayer.disconnect.server_full", vec![])
}

/// A ban's reason as shown to players (`BanListEntry.getReasonMessage`): the literal reason,
/// or `Banned by an operator.` when there is none.
pub fn reason_message(ban: &BanInfo) -> TextComponent {
    match &ban.reason {
        Some(reason) => TextComponent::text(reason.clone()),
        None => TextComponent::translatable("multiplayer.disconnect.banned.reason.default", vec![]),
    }
}

/// The login refusal of a banned player: `multiplayer.disconnect.banned.reason` with the
/// reason, plus `multiplayer.disconnect.banned.expiration` when the ban ends.
pub fn banned_login(ban: &BanInfo, zone: &TimeZone) -> TextComponent {
    refusal("multiplayer.disconnect.banned", ban, zone)
}

/// The login refusal of a banned address (`multiplayer.disconnect.banned_ip.*`).
pub fn ip_banned_login(ban: &BanInfo, zone: &TimeZone) -> TextComponent {
    refusal("multiplayer.disconnect.banned_ip", ban, zone)
}

fn refusal(prefix: &str, ban: &BanInfo, zone: &TimeZone) -> TextComponent {
    let message =
        TextComponent::translatable(format!("{prefix}.reason"), vec![reason_message(ban)]);
    match ban.expires_ms {
        Some(expires) => message.append(TextComponent::translatable(
            format!("{prefix}.expiration"),
            vec![TextComponent::text(expiry_date(expires, zone))],
        )),
        None => message,
    }
}

/// An expiry date as vanilla shows it in refusals (`yyyy-MM-dd 'at' HH:mm:ss z`), e.g.
/// `2026-12-01 at 10:00:00 UTC`, in `zone` with its abbreviation.
pub fn expiry_date(ms: i64, zone: &TimeZone) -> String {
    let timestamp = Timestamp::from_millisecond(ms).unwrap_or(if ms < 0 {
        Timestamp::MIN
    } else {
        Timestamp::MAX
    });
    timestamp
        .to_zoned(zone.clone())
        .strftime("%Y-%m-%d at %H:%M:%S %Z")
        .to_string()
}

/// An address as Java's `InetAddress.getHostAddress` writes it: dotted IPv4 (also for
/// IPv4-mapped IPv6 addresses), and IPv6 as eight lower-case hex groups without zero
/// compression (`0:0:0:0:0:0:0:1`). `/ban-ip <player>` stores this form.
pub fn ip_text(address: IpAddr) -> String {
    match address.to_canonical() {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => v6
            .segments()
            .iter()
            .map(|segment| format!("{segment:x}"))
            .collect::<Vec<_>>()
            .join(":"),
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, Ipv6Addr};

    use super::*;

    fn ban(reason: Option<&str>, expires_ms: Option<i64>) -> BanInfo {
        BanInfo {
            created_ms: 0,
            source: "Server".to_owned(),
            expires_ms,
            reason: reason.map(str::to_owned),
        }
    }

    #[test]
    fn expiry_dates_use_the_zone_abbreviation() {
        // 2026-12-01 10:00:00 UTC
        let ms = 1_796_119_200_000;
        assert_eq!(
            expiry_date(ms, &TimeZone::UTC),
            "2026-12-01 at 10:00:00 UTC"
        );
    }

    #[test]
    fn refusals_carry_the_reason_and_the_expiry() {
        let forever = banned_login(&ban(Some("Griefing"), None), &TimeZone::UTC);
        assert_eq!(
            forever,
            TextComponent::translatable(
                "multiplayer.disconnect.banned.reason",
                vec![TextComponent::text("Griefing")]
            )
        );
        let timed = ip_banned_login(&ban(None, Some(1_796_119_200_000)), &TimeZone::UTC);
        assert_eq!(
            timed,
            TextComponent::translatable(
                "multiplayer.disconnect.banned_ip.reason",
                vec![TextComponent::translatable(
                    "multiplayer.disconnect.banned.reason.default",
                    vec![]
                )]
            )
            .append(TextComponent::translatable(
                "multiplayer.disconnect.banned_ip.expiration",
                vec![TextComponent::text("2026-12-01 at 10:00:00 UTC")]
            ))
        );
    }

    #[test]
    fn addresses_are_written_like_java() {
        assert_eq!(ip_text(Ipv4Addr::new(203, 0, 113, 7).into()), "203.0.113.7");
        assert_eq!(ip_text(Ipv6Addr::LOCALHOST.into()), "0:0:0:0:0:0:0:1");
        assert_eq!(
            ip_text(Ipv4Addr::new(10, 0, 0, 1).to_ipv6_mapped().into()),
            "10.0.0.1"
        );
        assert_eq!(
            ip_text("2001:db8::abcd".parse().unwrap()),
            "2001:db8:0:0:0:0:0:abcd"
        );
    }
}
