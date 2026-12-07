//! The WireGuard configuration file (`wg0.conf`): parsing, the checks the
//! Network tab runs before it saves, and the masking of secret keys in the
//! editor. Sections and keys are case-insensitive, as in `wg-quick`.

/// What the editor shows in place of a private or preshared key.
pub const MASK: &str = "••••••";
/// Largest configuration the menu accepts.
pub const MAX_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    pub public_key: String,
    pub preshared_key: Option<String>,
    pub endpoint: Option<String>,
    pub allowed_ips: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conf {
    pub private_key: String,
    pub address: Vec<String>,
    pub dns: Vec<String>,
    pub peers: Vec<Peer>,
}

/// One section of the file: its lower-case name (empty before the first
/// header) and its `key = value` lines as (line index, lower-case key, value).
struct Section {
    name: String,
    entries: Vec<(usize, String, String)>,
}

/// The text without a `#` comment.
fn strip_comment(line: &str) -> &str {
    line.split('#').next().unwrap_or("")
}

fn lines_of(text: &str) -> Vec<String> {
    text.replace("\r\n", "\n").split('\n').map(str::to_string).collect()
}

fn scan(lines: &[String]) -> Vec<Section> {
    let mut out = vec![Section {
        name: String::new(),
        entries: Vec::new(),
    }];
    for (i, line) in lines.iter().enumerate() {
        let body = strip_comment(line).trim();
        if body.is_empty() {
            continue;
        }
        if body.starts_with('[') && body.ends_with(']') {
            out.push(Section {
                name: body[1..body.len() - 1].trim().to_ascii_lowercase(),
                entries: Vec::new(),
            });
        } else if let Some((k, v)) = body.split_once('=')
            && let Some(s) = out.last_mut()
        {
            s.entries.push((i, k.trim().to_ascii_lowercase(), v.trim().to_string()));
        }
    }
    out
}

fn first<'a>(s: &'a Section, key: &str) -> Option<&'a str> {
    s.entries.iter().find(|e| e.1 == key).map(|e| e.2.as_str())
}

fn list(s: &Section, key: &str) -> Vec<String> {
    s.entries
        .iter()
        .filter(|e| e.1 == key)
        .flat_map(|e| e.2.split(','))
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .collect()
}

/// A WireGuard key: 44 characters, base64 of 32 bytes (the last data
/// character has its two low bits clear, then one `=`).
pub fn key_ok(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 44
        && b[..42]
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || *c == b'+' || *c == b'/')
        && b"AEIMQUYcgkosw048".contains(&b[42])
        && b[43] == b'='
}

/// Parses and validates a configuration.
pub fn parse(text: &str) -> Result<Conf, String> {
    if text.len() > MAX_BYTES {
        return Err("The configuration is larger than 64 KiB".into());
    }
    let sections = scan(&lines_of(text));
    let mut interfaces = sections.iter().filter(|s| s.name == "interface");
    let iface = interfaces.next().ok_or("No [Interface] section")?;
    if interfaces.next().is_some() {
        return Err("More than one [Interface] section".into());
    }
    let private_key = first(iface, "privatekey").ok_or("[Interface] has no PrivateKey")?;
    let peer_sections: Vec<&Section> = sections.iter().filter(|s| s.name == "peer").collect();
    if peer_sections.is_empty() {
        return Err("No [Peer] section".into());
    }
    let mut peers = Vec::new();
    for p in peer_sections {
        let public_key = first(p, "publickey").ok_or("A [Peer] has no PublicKey")?;
        let allowed_ips = list(p, "allowedips");
        if allowed_ips.is_empty() {
            return Err("A [Peer] has no AllowedIPs".into());
        }
        peers.push(Peer {
            public_key: public_key.to_string(),
            preshared_key: first(p, "presharedkey").map(str::to_string),
            endpoint: first(p, "endpoint").map(str::to_string),
            allowed_ips,
        });
    }
    if !key_ok(private_key) {
        return Err("PrivateKey is not a WireGuard key".into());
    }
    if peers.iter().any(|p| !key_ok(&p.public_key)) {
        return Err("PublicKey is not a WireGuard key".into());
    }
    Ok(Conf {
        private_key: private_key.to_string(),
        address: list(iface, "address"),
        dns: list(iface, "dns"),
        peers,
    })
}

/// Rewrites the value of every `PrivateKey`/`PresharedKey` line with `f(section index, key, old value)`;
/// every other byte stays. `f` returns the new value or an error.
fn rewrite(
    text: &str,
    mut f: impl FnMut(usize, &str, &str) -> Result<Option<String>, String>,
) -> Result<String, String> {
    let mut lines = lines_of(text);
    // Line index -> section index.
    let sections = scan(&lines);
    let mut targets = Vec::new();
    for (si, s) in sections.iter().enumerate() {
        for (i, k, v) in &s.entries {
            if k == "privatekey" || k == "presharedkey" {
                targets.push((si, *i, k.clone(), v.clone()));
            }
        }
    }
    for (si, i, k, v) in targets {
        let Some(new) = f(si, &k, &v)? else { continue };
        let line = &lines[i];
        let eq = line.find('=').unwrap_or(0);
        let (head, rest) = line.split_at(eq + 1);
        let (body, comment) = match rest.find('#') {
            Some(h) => rest.split_at(h),
            None => (rest, ""),
        };
        let lead = &body[..body.len() - body.trim_start().len()];
        let trail = &body[body.trim_end().len()..];
        lines[i] = format!("{head}{lead}{new}{trail}{comment}");
    }
    Ok(lines.join("\n"))
}

/// The text with every private and preshared key replaced by `MASK`.
pub fn mask(text: &str) -> String {
    rewrite(text, |_, _, _| Ok(Some(MASK.to_string()))).unwrap_or_default()
}

/// Puts the saved keys back where the editor still shows `MASK`; a value
/// typed in its place is kept. Preshared keys are matched by the peer's
/// public key, so peers can be reordered.
pub fn unmask(edited: &str, saved: Option<&str>) -> Result<String, String> {
    let saved_sections = saved.map(|t| scan(&lines_of(t))).unwrap_or_default();
    let saved_private = saved_sections
        .iter()
        .find(|s| s.name == "interface")
        .and_then(|s| first(s, "privatekey"))
        .map(str::to_string);
    let edited_sections = scan(&lines_of(edited));
    rewrite(edited, |si, key, value| {
        if value != MASK {
            return Ok(None);
        }
        if key == "privatekey" {
            return saved_private
                .clone()
                .map(Some)
                .ok_or_else(|| "The masked PrivateKey has no saved value; paste the key".to_string());
        }
        let public = first(&edited_sections[si], "publickey").unwrap_or("");
        saved_sections
            .iter()
            .filter(|s| s.name == "peer" && first(s, "publickey") == Some(public))
            .find_map(|s| first(s, "presharedkey"))
            .map(|v| Some(v.to_string()))
            .ok_or_else(|| {
                let short: String = public.chars().take(8).collect();
                format!("The masked PresharedKey of peer {short}… has no saved value")
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const K1: &str = "yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmk=";
    const K2: &str = "xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=";
    const K3: &str = "TrMvSoP4jYQlY6RIzBgbssQqY3vxI2Pi+y71lOWWXX0=";
    const K4: &str = "gN65BkIKy1eCE9pP1wdc8ROUtkHLF2PfAqYdyYBz6EA=";

    fn conf() -> String {
        format!(
            "[Interface]\nPrivateKey = {K1}\nAddress = 10.8.0.2/24\nDNS = 10.8.0.1\n\n\
             [Peer]\nPublicKey = {K2}\nPresharedKey = {K3}\nEndpoint = vpn.example:51820\n\
             AllowedIPs = 10.8.0.0/24, 192.168.0.0/16 # office\n"
        )
    }

    #[test]
    fn key_ok_takes_base64_of_32_bytes() {
        assert!(key_ok(K1));
        assert!(!key_ok(&K1[..43]));
        assert!(!key_ok(&format!("{K1}=")));
        assert!(!key_ok(&format!("!{}", &K1[1..])));
        assert!(!key_ok("yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmB="));
    }

    #[test]
    fn parse_requires_interface_key_and_a_peer() {
        let e = |t: &str| parse(t).unwrap_err();
        let peer = format!("[Peer]\nPublicKey = {K2}\nAllowedIPs = 0.0.0.0/0\n");
        let iface = format!("[Interface]\nPrivateKey = {K1}\n");
        assert_eq!(e(&peer), "No [Interface] section");
        assert_eq!(
            e(&format!("{iface}[Interface]\nPrivateKey = {K1}\n{peer}")),
            "More than one [Interface] section"
        );
        assert_eq!(
            e(&format!("[Interface]\nAddress = 1.2.3.4/32\n{peer}")),
            "[Interface] has no PrivateKey"
        );
        assert_eq!(e(&iface), "No [Peer] section");
        assert_eq!(
            e(&format!("{iface}[Peer]\nAllowedIPs = 0.0.0.0/0\n")),
            "A [Peer] has no PublicKey"
        );
        assert_eq!(
            e(&format!("{iface}[Peer]\nPublicKey = {K2}\n")),
            "A [Peer] has no AllowedIPs"
        );
        assert_eq!(
            e(&format!("[Interface]\nPrivateKey = abc\n{peer}")),
            "PrivateKey is not a WireGuard key"
        );
        assert_eq!(
            e(&format!("{iface}[Peer]\nPublicKey = abc\nAllowedIPs = 1.2.3.4/32\n")),
            "PublicKey is not a WireGuard key"
        );
        assert_eq!(e(&"#".repeat(MAX_BYTES + 1)), "The configuration is larger than 64 KiB");
        let c = parse(&conf()).unwrap();
        assert_eq!(c.private_key, K1);
        assert_eq!(c.peers[0].allowed_ips, ["10.8.0.0/24", "192.168.0.0/16"]);
        assert_eq!(c.peers[0].endpoint.as_deref(), Some("vpn.example:51820"));
        assert_eq!(c.peers[0].preshared_key.as_deref(), Some(K3));
    }

    #[test]
    fn parse_accepts_hooks_dns_and_mixed_case() {
        let t = format!(
            "[interface]\nprivatekey = {K1}\nPostUp = iptables -A FORWARD -i %i -j ACCEPT\n\
             Table = off\nMTU = 1380\ndns = 10.8.0.1, corp.example\n\
             [peer]\npublickey={K2}\nallowedips=0.0.0.0/0\n"
        );
        let c = parse(&t).unwrap();
        assert_eq!(c.dns, ["10.8.0.1", "corp.example"]);
        assert_eq!(c.peers.len(), 1);
    }

    #[test]
    fn mask_hides_private_and_preshared_keys() {
        let t = conf();
        let m = mask(&t);
        assert_eq!(m.matches(MASK).count(), 2);
        assert!(!m.contains(K1) && !m.contains(K3));
        let keep = |s: &str| -> Vec<String> {
            s.lines()
                .filter(|l| !l.contains("Key = ") || l.contains("PublicKey"))
                .map(str::to_string)
                .collect()
        };
        assert_eq!(keep(&t), keep(&m));
        assert_eq!(m.lines().count(), t.lines().count());
    }

    #[test]
    fn mask_keeps_spacing_comments_and_normalises_line_ends() {
        let t = format!("[Interface]\r\nprivatekey=  {K1}  # mine\r\n");
        assert_eq!(mask(&t), format!("[Interface]\nprivatekey=  {MASK}  # mine\n"));
    }

    #[test]
    fn unmask_restores_masked_keys() {
        let t = conf();
        assert_eq!(unmask(&mask(&t), Some(&t)), Ok(t));
    }

    #[test]
    fn unmask_matches_preshared_keys_by_public_key() {
        let saved = format!(
            "[Interface]\nPrivateKey = {K1}\n[Peer]\nPublicKey = {K2}\nPresharedKey = {K3}\nAllowedIPs = 1.1.1.1/32\n\
             [Peer]\nPublicKey = {K4}\nPresharedKey = {K1}\nAllowedIPs = 2.2.2.2/32\n"
        );
        let edited = format!(
            "[Interface]\nPrivateKey = {MASK}\n[Peer]\nPublicKey = {K4}\nPresharedKey = {MASK}\nAllowedIPs = 2.2.2.2/32\n\
             [Peer]\nPublicKey = {K2}\nPresharedKey = {MASK}\nAllowedIPs = 1.1.1.1/32\n"
        );
        let want = format!(
            "[Interface]\nPrivateKey = {K1}\n[Peer]\nPublicKey = {K4}\nPresharedKey = {K1}\nAllowedIPs = 2.2.2.2/32\n\
             [Peer]\nPublicKey = {K2}\nPresharedKey = {K3}\nAllowedIPs = 1.1.1.1/32\n"
        );
        assert_eq!(unmask(&edited, Some(&saved)), Ok(want));
        let with_c = format!("{edited}[Peer]\nPublicKey = {K3}\nPresharedKey = {MASK}\nAllowedIPs = 3.3.3.3/32\n");
        let e = unmask(&with_c, Some(&saved)).unwrap_err();
        assert!(e.contains(&K3[..8]), "{e}");
    }

    #[test]
    fn unmask_takes_a_new_value_as_typed() {
        let t = conf();
        let edited = t.replace(K1, K4);
        let out = unmask(&edited, Some(&t)).unwrap();
        assert!(out.contains(K4) && !out.contains(K1));
    }

    #[test]
    fn a_masked_key_without_a_saved_value_is_an_error() {
        let masked = mask(&conf());
        assert_eq!(
            unmask(&masked, None),
            Err("The masked PrivateKey has no saved value; paste the key".to_string())
        );
    }
}
