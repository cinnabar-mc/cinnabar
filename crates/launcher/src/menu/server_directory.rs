//! Cinnabar's public server directory, and the on-device match that names the listed server a
//! player is on without its address leaving the device.

use super::{
    address::split_address,
    view::{EXPERIENCE_ADDRESS_PREFIX, MenuServerCard, ServerDetails},
};
use serde::Deserialize;
use serde_json::Value;
use std::{collections::HashMap, net::IpAddr, num::NonZeroU16};

/// Most partner rows shown; checked against the pinned API schema.
pub const MAX_PARTNERS: usize = 3;
/// Most popular rows shown; checked against the pinned API schema.
pub const MAX_POPULAR: usize = 8;
const MAX_ID_BYTES: usize = 64;
const MAX_HOST_BYTES: usize = 253;

/// Why a server holds a partner row.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Relationship {
    Paid,
    Partner,
    Pick,
}

impl Relationship {
    /// The badge on the row; paid rows never pass for anything else.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Paid => "Sponsored",
            Self::Partner => "Partner",
            Self::Pick => "Cinnabar pick",
        }
    }

    /// The sentence shown with the server's details.
    pub const fn disclosure(self) -> &'static str {
        match self {
            Self::Paid => "This server paid to be listed here.",
            Self::Partner => "Listed through a partnership with Cinnabar.",
            Self::Pick => "Chosen by the Cinnabar team. This is not a paid listing.",
        }
    }
}

/// One reviewed public server.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DirectoryServer {
    /// The only part of a listing ever sent back to the API.
    pub id: String,
    pub card: MenuServerCard,
    pub details: ServerDetails,
    banner_url: String,
    match_hosts: Vec<String>,
    match_suffixes: Vec<String>,
    experience_ids: Vec<String>,
}

/// The servers the API publishes, with the rows two sections of the Servers tab show.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ServerDirectory {
    pub revision: u64,
    pub servers: Vec<DirectoryServer>,
    partners: Vec<(usize, Relationship)>,
    popular: Vec<usize>,
    /// Entries this client could not use, for the log.
    pub skipped: usize,
}

#[derive(Deserialize)]
struct Document {
    revision: u64,
    servers: Vec<Value>,
    placements: Vec<Value>,
    popular: Vec<Value>,
}

#[derive(Deserialize)]
struct Entry {
    id: String,
    name: String,
    summary: String,
    join_host: String,
    join_port: NonZeroU16,
    match_hosts: Vec<String>,
    match_suffixes: Vec<String>,
    experience_ids: Vec<String>,
    icon: Option<String>,
    banner: Option<String>,
}

#[derive(Deserialize)]
struct Placement {
    server_id: String,
    relationship: Relationship,
}

/// Whether `id` is one the API accepts back. A dot or colon is refused, so no IP or full host name passes.
fn valid_id(id: &str) -> bool {
    id.len() <= MAX_ID_BYTES
        && !id.starts_with('-')
        && !id.is_empty()
        && id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// Whether `host` is a plain DNS name or IPv4 address, never a menu route such as a Realm's.
fn valid_host(host: &str) -> bool {
    host.len() <= MAX_HOST_BYTES
        && host.split('.').all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}

/// The API's address of the image with this digest; empty without a valid one.
fn artwork_url(digest: Option<String>) -> String {
    let valid = |digest: &String| {
        digest.len() == 64
            && digest
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    };
    digest.filter(valid).map_or_else(String::new, |digest| {
        let origin = bridge::contract::CINNABAR_API_BASE_URL;
        format!("{origin}/v1/servers/assets/{digest}")
    })
}

impl DirectoryServer {
    fn admit(entry: Entry) -> Option<Self> {
        if !valid_id(&entry.id) || !valid_host(&entry.join_host) || entry.name.trim().is_empty() {
            return None;
        }
        Some(Self {
            card: MenuServerCard {
                name: entry.name,
                address: format!("{}:{}", entry.join_host, entry.join_port),
                caption: entry.summary.clone(),
                image_path: String::new(),
                icon: None,
            },
            details: ServerDetails {
                description: entry.summary,
                logo_url: artwork_url(entry.icon),
                ..ServerDetails::default()
            },
            id: entry.id,
            banner_url: artwork_url(entry.banner),
            match_hosts: entry.match_hosts,
            match_suffixes: entry.match_suffixes,
            experience_ids: entry.experience_ids,
        })
    }
}

impl ServerDirectory {
    /// Reads a published directory, skipping entries it cannot use. A placement whose
    /// relationship is unknown is one of them, because its row could not be labelled honestly.
    pub fn parse(body: &[u8]) -> serde_json::Result<Self> {
        let document: Document = serde_json::from_slice(body)?;
        let mut directory = Self {
            revision: document.revision,
            ..Self::default()
        };
        let mut admitted = HashMap::new();
        for entry in document.servers {
            let server = serde_json::from_value(entry)
                .ok()
                .and_then(DirectoryServer::admit)
                .filter(|server| !admitted.contains_key(&server.id));
            match server {
                Some(server) => {
                    admitted.insert(server.id.clone(), directory.servers.len());
                    directory.servers.push(server);
                }
                None => directory.skipped += 1,
            }
        }
        for placement in document.placements {
            let placed = serde_json::from_value::<Placement>(placement)
                .ok()
                .and_then(|row| Some((*admitted.get(&row.server_id)?, row.relationship)));
            match placed {
                Some(row) if directory.partners.len() < MAX_PARTNERS => {
                    directory.partners.push(row);
                }
                _ => directory.skipped += 1,
            }
        }
        for id in document.popular {
            match id.as_str().and_then(|id| admitted.get(id).copied()) {
                Some(index) if directory.popular.len() < MAX_POPULAR => {
                    directory.popular.push(index);
                }
                _ => directory.skipped += 1,
            }
        }
        Ok(directory)
    }

    /// The partner row at `index`, in the API's order.
    pub fn partner(&self, index: usize) -> Option<(&DirectoryServer, Relationship)> {
        let &(server, relationship) = self.partners.get(index)?;
        Some((&self.servers[server], relationship))
    }

    /// The popular row at `index`, most played first.
    pub fn popular(&self, index: usize) -> Option<&DirectoryServer> {
        self.popular.get(index).map(|&server| &self.servers[server])
    }

    /// The artwork URL and cache path to fill of each server that has a row.
    pub fn artwork(&mut self) -> impl Iterator<Item = (&str, &mut String)> {
        let partners = self.partners.iter().map(|(server, _)| *server);
        let rows: Vec<usize> = partners.chain(self.popular.iter().copied()).collect();
        self.servers
            .iter_mut()
            .enumerate()
            .filter(move |(index, _)| rows.contains(index))
            .flat_map(|(_, server)| {
                let ServerDetails {
                    logo_url, banner, ..
                } = &mut server.details;
                [
                    (logo_url.as_str(), &mut server.card.image_path),
                    (server.banner_url.as_str(), banner),
                ]
            })
    }

    /// The listed server a menu address joins. It runs on this device, and `None` means the
    /// destination is private as far as Cinnabar is concerned.
    pub fn find(&self, address: &str) -> Option<&DirectoryServer> {
        let address = address.trim();
        if let Some(id) = address.strip_prefix(EXPERIENCE_ADDRESS_PREFIX) {
            let lists = |known: &String| known.eq_ignore_ascii_case(id);
            return self
                .servers
                .iter()
                .find(|server| server.experience_ids.iter().any(lists));
        }
        let (host, port) = split_address(address);
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        // Realms, friends' worlds, LAN worlds and raw NetherNet targets are routes, not hosts.
        if !valid_host(&host) {
            return None;
        }
        // Read as a number, because a saved address may spell it with leading zeros.
        let endpoint = port
            .parse::<u16>()
            .ok()
            .map(|port| format!("{host}:{port}"));
        let joins = |server: &&DirectoryServer| {
            endpoint
                .as_ref()
                .is_some_and(|endpoint| server.card.address.eq_ignore_ascii_case(endpoint))
        };
        let names = |server: &&DirectoryServer| {
            let mut hosts = server.match_hosts.iter();
            hosts.any(|known| known.eq_ignore_ascii_case(&host))
        };
        // Two listings may share a host, so the one at this very endpoint comes first.
        let servers = self.servers.iter();
        let exact = servers
            .clone()
            .find(joins)
            .or_else(|| servers.clone().find(names));
        if exact.is_some() || host.parse::<IpAddr>().is_ok() {
            return exact;
        }
        // The longest suffix wins, so a network's own entry beats one for its parent domain.
        self.servers
            .iter()
            .filter_map(|server| {
                let suffixes = server.match_suffixes.iter();
                let longest = suffixes
                    .filter(|suffix| under(&host, suffix))
                    .map(String::len);
                Some((longest.max()?, server))
            })
            .reduce(|best, next| if next.0 > best.0 { next } else { best })
            .map(|(_, server)| server)
    }
}

/// Whether `host` is `suffix` or a subdomain of it, never a name that merely ends alike.
fn under(host: &str, suffix: &str) -> bool {
    host.len().checked_sub(suffix.len()).is_some_and(|start| {
        host.as_bytes()[start..].eq_ignore_ascii_case(suffix.as_bytes())
            && (start == 0 || host.as_bytes()[start - 1] == b'.')
    })
}

#[cfg(test)]
mod tests;
