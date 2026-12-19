//! Split-tunnel destinations. Each virtual address always denotes the same
//! hostname, even if a client retains a DNS answer across a VPN restart.
//! No request headers, TLS certificates or session keys enter this module.
use super::*;
use hickory_proto::{
    op::{Message, MessageType},
    rr::{rdata::A, RData, Record, RecordType},
};
use std::net::Ipv4Addr;

mod bulk;
mod device;
pub(super) mod stack;
pub(super) mod strategy;
#[cfg(test)]
mod tests;

// Append only. No user-supplied hostnames, generic GitHub Pages or wildcards.
// Pages, SSH-only hosts and non-GitHub lookups stay on Android's network.
const HOSTS: &[&str] = &[
    "github.com",
    "api.github.com",
    "codeload.github.com",
    "release-assets.githubusercontent.com",
    "objects.githubusercontent.com",
    "raw.githubusercontent.com",
    "github.githubassets.com",
    "avatars.githubusercontent.com",
    "uploads.github.com",
    "gist.github.com",
    "gist.githubusercontent.com",
    "user-images.githubusercontent.com",
    "private-user-images.githubusercontent.com",
    "media.githubusercontent.com",
    "github-cloud.s3.amazonaws.com",
    "github-production-release-asset-2e65be.s3.amazonaws.com",
    "github-production-repository-file-5c1aeb.s3.amazonaws.com",
    "github-production-user-asset-6210df.s3.amazonaws.com",
    "www.github.com",
];

fn destination(address: Ipv4Addr) -> Option<&'static str> {
    let [198, 18, 1, index] = address.octets() else {
        return None;
    };
    HOSTS.get(index.checked_sub(1)? as usize).copied()
}

/// Only the app VPN calls this. The DNS-only service must never advertise
/// synthetic addresses. Reply NODATA for alternate address hints rather
/// than attributing them to an unrelated IP on a different network.
pub(super) fn dns(packet: &[u8]) -> Option<Vec<u8>> {
    let (query, host, kind) = mobile::checked_question(packet)?;
    let index = HOSTS.iter().position(|h| *h == host)? + 1;
    let q = query.queries().first()?;
    let mut answer = Message::new();
    answer
        .set_id(query.id())
        .set_message_type(MessageType::Response)
        .set_recursion_desired(query.recursion_desired())
        .set_recursion_available(true)
        .add_query(q.clone());
    match kind {
        RecordType::A => {
            let ip = Ipv4Addr::new(198, 18, 1, u8::try_from(index).ok()?);
            answer.add_answer(Record::from_rdata(q.name().clone(), 10, RData::A(A(ip))));
        }
        RecordType::AAAA | RecordType::HTTPS | RecordType::SVCB => {}
        _ => return None,
    }
    answer.to_vec().ok()
}
