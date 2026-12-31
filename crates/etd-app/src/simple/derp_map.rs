//! Explicit one-shot imports. Only expanded peer URIs enter a network draft.
use super::derp::endpoint;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

const LIMIT: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Source,
    Download,
    Timeout,
    Size,
    Invalid,
    NoNodes,
    TooMany,
}

/// One import belongs to one editor. Dropping its receiver cancels a pending download.
#[derive(Clone)]
pub struct Import {
    source: String,
    reply: async_channel::Sender<Result<Vec<String>, Error>>,
}

impl PartialEq for Import {
    fn eq(&self, other: &Self) -> bool {
        self.reply.same_channel(&other.reply)
    }
}

impl std::fmt::Debug for Import {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DERP map import")
    }
}

impl Import {
    /// Prepare a request for the application runtime, without opening a file or URL.
    pub fn new(source: String) -> (Self, async_channel::Receiver<Result<Vec<String>, Error>>) {
        let (reply, receiver) = async_channel::bounded(1);
        (Self { source, reply }, receiver)
    }

    pub(crate) async fn run(self) {
        tokio::select! {
            _ = self.reply.closed() => {},
            result = load(&self.source) => { let _ = self.reply.try_send(result); }
        }
    }
}

async fn load(source: &str) -> Result<Vec<String>, Error> {
    if source.len() > LIMIT {
        return Err(Error::Size);
    }
    let source = source.trim();
    if source.starts_with('{') {
        return parse(source.as_bytes());
    }
    let url = url::Url::parse(source).map_err(|_| Error::Source)?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.port() == Some(0)
    {
        return Err(Error::Source);
    }
    let bytes = tokio::time::timeout(Duration::from_secs(10), download(url))
        .await
        .map_err(|_| Error::Timeout)??;
    parse(&bytes)
}

async fn download(url: url::Url) -> Result<Vec<u8>, Error> {
    let mut response = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| Error::Download)?
        .get(url)
        .send()
        .await
        .map_err(|_| Error::Download)?;
    if !response.status().is_success() {
        return Err(Error::Download);
    }
    if response.content_length().is_some_and(|n| n > LIMIT as u64) {
        return Err(Error::Size);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| Error::Download)? {
        if chunk.len() > LIMIT - bytes.len() {
            return Err(Error::Size);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

#[derive(Deserialize)]
struct Map {
    #[serde(rename = "Regions")]
    regions: BTreeMap<u32, Region>,
}
#[derive(Deserialize)]
struct Region {
    #[serde(rename = "RegionID")]
    id: u32,
    #[serde(rename = "Nodes")]
    nodes: Vec<Node>,
}
#[derive(Deserialize)]
struct Node {
    #[serde(rename = "RegionID", default)]
    id: u32,
    #[serde(rename = "HostName", default)]
    host: String,
    #[serde(rename = "DERPPort", default)]
    port: u16,
    #[serde(rename = "STUNOnly", default)]
    stun: bool,
    #[serde(rename = "InsecureForTests", default)]
    insecure: bool,
}

fn parse(input: &[u8]) -> Result<Vec<String>, Error> {
    let map: Map = serde_json::from_slice(input).map_err(|_| Error::Invalid)?;
    if map.regions.len() > 256 {
        return Err(Error::Invalid);
    }
    let mut peers = Vec::new();
    let mut seen = BTreeSet::new();
    for (id, region) in map.regions {
        if id == 0 || region.id != id || region.nodes.len() > 32 {
            return Err(Error::Invalid);
        }
        for node in region.nodes {
            if node.insecure {
                return Err(Error::Invalid);
            }
            if node.stun {
                continue;
            }
            if node.id != id || !crate::pro::toml_transfer::dns_name(&node.host) {
                return Err(Error::Invalid);
            }
            let port = if node.port == 0 { 443 } else { node.port };
            let peer = endpoint(&format!("derp://{}:{port}", node.host)).ok_or(Error::Invalid)?;
            if seen.insert(peer.clone()) {
                peers.push(peer);
                if peers.len() > 1024 {
                    return Err(Error::TooMany);
                }
            }
        }
    }
    if peers.is_empty() {
        return Err(Error::NoNodes);
    }
    Ok(peers)
}

/// Recheck the current draft at append time. An overfull import changes nothing.
pub fn additions<'a>(
    existing: impl Iterator<Item = &'a str>,
    peers: &[String],
) -> Result<Vec<String>, Error> {
    let mut seen = BTreeSet::new();
    let mut count = 0;
    for uri in existing.map(str::trim).filter(|s| !s.is_empty()) {
        count += 1;
        if let Some(normalized) = endpoint(uri) {
            seen.insert(normalized);
        }
    }
    let new: Vec<_> = peers
        .iter()
        .filter(|p| !seen.contains(*p))
        .cloned()
        .collect();
    if count + new.len() > 1024 {
        return Err(Error::TooMany);
    }
    Ok(new)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAP: &str = r#"{"Regions":{"1":{"RegionID":1,"Nodes":[{"STUNOnly":true},{"RegionID":1,"HostName":"Relay.example","DERPPort":0},{"RegionID":1,"HostName":"relay.example"}]}}}"#;

    #[tokio::test]
    async fn derp_map_is_bounded_and_deduplicated_against_the_current_draft() {
        let peers = load(MAP).await.unwrap();
        assert_eq!(peers, ["derp://relay.example:443"]);
        assert!(
            additions(["DERP://relay.example/"].into_iter(), &peers)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            additions(std::iter::repeat_n("tcp://host:1", 1024), &peers),
            Err(Error::TooMany)
        );
        assert_eq!(load(&" ".repeat(LIMIT + 1)).await, Err(Error::Size));
        for source in [
            "file:///map",
            "https://user@example.org",
            "https://example.org/#part",
        ] {
            assert_eq!(load(source).await, Err(Error::Source));
        }
    }

    #[test]
    fn derp_map_rejects_invalid_regions_nodes_and_insecure_servers() {
        for bad in [
            MAP.replace("Relay.example", "a/path"),
            MAP.replace("\"DERPPort\":0", "\"InsecureForTests\":true"),
            MAP.replace("\"RegionID\":1", "\"RegionID\":2"),
            MAP.replace("\"DERPPort\":0", "\"DERPPort\":65536"),
        ] {
            assert_eq!(parse(bad.as_bytes()), Err(Error::Invalid));
        }
        let mut map: serde_json::Value = serde_json::from_str(MAP).unwrap();
        map["Regions"]["1"]["Nodes"] =
            serde_json::json!(vec![serde_json::json!({"STUNOnly":true}); 33]);
        assert_eq!(parse(map.to_string().as_bytes()), Err(Error::Invalid));
        assert_eq!(parse(br#"{"Regions":{}}"#), Err(Error::NoNodes));
    }
}
