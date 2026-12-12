//! The ad blocker: which servers are on the list of ad and tracker hosts.
//! The list is searched where it lies inside the program file, so it takes no memory of its own.

use std::cmp::Ordering;

const LIST: &str = include_str!("blocklist.txt"); // licence and comments, a blank line, then sorted host names

/// The host part of an address: no user name, port or path.
pub fn host_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or("", |p| p.1);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit('@').next().unwrap_or("");
    host.split(':').next().unwrap_or("")
}

/// True if a request for `url`, made by the page at `page`, goes to a listed server. A site's own server never counts.
pub fn blocked(url: &str, page: &str) -> bool {
    let host = host_of(url);
    !host.is_empty() && host != host_of(page) && listed(LIST.split_once("\n\n").map_or("", |p| p.1), host)
}

/// Binary search over lines sorted byte by byte.
fn listed(sorted: &str, name: &str) -> bool {
    let bytes = sorted.as_bytes();
    let (mut low, mut high) = (0, bytes.len()); // both always at the start of a line
    while low < high {
        let middle = low + (high - low) / 2;
        let start = bytes[low..middle].iter().rposition(|&c| c == b'\n').map_or(low, |i| low + i + 1);
        let end = bytes[start..].iter().position(|&c| c == b'\n').map_or(bytes.len(), |i| start + i);
        match bytes[start..end].cmp(name.as_bytes()) {
            Ordering::Equal => return true,
            Ordering::Less => low = end + 1,
            Ordering::Greater => high = start,
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_and_search() {
        assert_eq!(host_of("https://me@ads.example:8080/x?y#z"), "ads.example");
        assert_eq!(host_of("data:text/html,x"), "");
        let list = "a.com\nb-b.com\nb.com\nz.com\n";
        for name in list.lines() {
            assert!(listed(list, name), "{name}");
        }
        for name in ["", "a.co", "a.comm", "0.com", "c.com", "zz.com"] {
            assert!(!listed(list, name), "{name}");
        }
    }

    #[test]
    fn the_real_list() {
        let body = LIST.split_once("\n\n").unwrap().1;
        let names: Vec<_> = body.lines().collect();
        assert!(names.len() > 50_000 && names.windows(2).all(|w| w[0] < w[1]));
        assert!(names.iter().step_by(997).all(|n| listed(body, n)));
        assert!(blocked("https://ad.doubleclick.net/x", "https://news.example/"));
        assert!(!blocked("https://ad.doubleclick.net/x", "https://ad.doubleclick.net/")); // visited on purpose
        assert!(!blocked("https://www.youtube.com/watch", "https://news.example/"));
    }
}
