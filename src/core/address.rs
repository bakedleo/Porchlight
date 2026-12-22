//! Console addresses as people type or paste them.

/// "https://192.168.1.1/protect/dashboard" -> "192.168.1.1": the host, with its port when given.
pub fn clean_address(typed: &str) -> String {
    let t = typed.trim();
    let (scheme, rest) = match t.split_once("://") {
        Some((s, r)) => (s.to_ascii_lowercase(), r),
        None => (String::new(), t),
    };
    let host = rest.split(['/', '\\', '?', '#']).next().unwrap_or("");
    let host = host.rsplit('@').next().unwrap_or("").trim().to_ascii_lowercase();
    // the port of plain http is of no use: the console is asked over https
    let host = if scheme == "http" { host.strip_suffix(":80").unwrap_or(&host).to_string() } else { host };
    host.strip_suffix(":443").unwrap_or(&host).trim_end_matches(['.', ':']).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_cleaned() {
        for (typed, want) in [
            ("192.168.1.1", "192.168.1.1"),
            (" https://192.168.1.1/ ", "192.168.1.1"),
            ("http://192.168.1.1", "192.168.1.1"),
            ("HTTPS://Unifi.Local/protect/dashboard?x=1#a", "unifi.local"),
            ("http://unifi:80/", "unifi"),
            ("https://unifi:443", "unifi"),
            ("unifi.example.com:8443/network/default", "unifi.example.com:8443"),
            ("//", ""),
            ("https://", ""),
            ("", ""),
        ] {
            assert_eq!(clean_address(typed), want, "{typed}");
        }
    }
}
