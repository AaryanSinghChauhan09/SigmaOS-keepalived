//! keepalived.conf parser and VRRP config model.
//!
//! Faithful to keepalived(5)/keepalived.conf(5): hierarchical blocks
//! (`global_defs`, `vrrp_instance`, `virtual_server`, `vrrp_sync_group`),
//! `!`/`#` comment lines, `}`-terminated blocks, `name args` directives.

use std::collections::BTreeMap;

/// One `name args...` directive inside a block.
#[derive(Debug, Clone, PartialEq)]
pub struct Directive {
    pub name: String,
    /// All whitespace-separated tokens after the name.
    pub args: Vec<String>,
}

impl Directive {
    pub fn value(&self) -> &str {
        self.args.first().map(|s| s.as_str()).unwrap_or("")
    }
}

/// A configuration block (`kind args { ... }`).
#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    /// Block type name (e.g. "vrrp_instance", "real_server", "TCP_CHECK").
    pub kind: String,
    /// Arguments on the opening line (e.g. virtual_server IP port).
    pub args: Vec<String>,
    pub directives: Vec<Directive>,
    pub children: Vec<Block>,
    /// Source line where the block opened.
    pub line: usize,
}

impl Block {
    pub fn directive(&self, name: &str) -> Option<&Directive> {
        self.directives.iter().find(|d| d.name == name)
    }

    pub fn children_of<'a>(&'a self, kind: &'a str) -> impl Iterator<Item = &'a Block> + 'a {
        self.children.iter().filter(move |b| b.kind == kind)
    }
}

/// Top-level keepalived config, classified by block kind.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct KeepalivedConfig {
    pub global_defs: Vec<Block>,
    pub vrrp_instances: Vec<Block>,
    pub vrrp_sync_groups: Vec<Block>,
    pub virtual_servers: Vec<Block>,
    /// Bare top-level directives (lenient; real configs keep these in blocks).
    pub top_directives: Vec<Directive>,
    /// Other top-level blocks preserved.
    pub other: Vec<Block>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ParseError {
    /// `}` without matching `{`.
    UnbalancedClose { line: usize },
    /// EOF inside a block.
    UnclosedBlock { kind: String, line: usize },
}

/// Tokenize one logical line into whitespace-separated tokens,
/// honoring `"`/`'` quoting (keepalived supports quoted strings).
fn tokenize(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut has = false;
    for c in line.chars() {
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                } else {
                    cur.push(c);
                }
            }
            None => match c {
                '"' | '\'' => {
                    quote = Some(c);
                    has = true;
                }
                c if c.is_whitespace() => {
                    if has || !cur.is_empty() {
                        out.push(std::mem::take(&mut cur));
                        has = false;
                    }
                }
                _ => {
                    cur.push(c);
                    has = true;
                }
            },
        }
    }
    if has || !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn strip_punct(t: &str) -> &str {
    t.trim_end_matches([';', ','])
}

/// Parse keepalived.conf text.
pub fn parse(text: &str) -> Result<KeepalivedConfig, ParseError> {
    // Each stack frame accumulates a Block under construction.
    struct Frame {
        kind: String,
        args: Vec<String>,
        line: usize,
        block: Block,
    }

    let mut cfg = KeepalivedConfig::default();
    let mut roots: Vec<Block> = Vec::new();
    let mut stack: Vec<Frame> = Vec::new();

    for (idx, raw) in text.lines().enumerate() {
        let line_no = idx + 1;
        let line = raw.trim();
        if line.is_empty() || line.starts_with('!') || line.starts_with('#') {
            continue;
        }
        // A line may hold several `}` closers or `} name {` transitions;
        // process tokens sequentially.
        let toks = tokenize(line);
        let mut i = 0;
        while i < toks.len() {
            let t = toks[i].as_str();
            if t == "}" {
                let Some(f) = stack.pop() else {
                    return Err(ParseError::UnbalancedClose { line: line_no });
                };
                let blk = Block {
                    kind: f.kind,
                    args: f.args,
                    directives: f.block.directives,
                    children: f.block.children,
                    line: f.line,
                };
                if let Some(parent) = stack.last_mut() {
                    parent.block.children.push(blk);
                } else {
                    roots.push(blk);
                }
                i += 1;
                continue;
            }
            if t == "{" {
                // anonymous block opener `{` alone — treat as kind "{}"
                stack.push(Frame {
                    kind: "{}".into(),
                    args: vec![],
                    line: line_no,
                    block: Block {
                        kind: String::new(),
                        args: vec![],
                        directives: vec![],
                        children: vec![],
                        line: line_no,
                    },
                });
                i += 1;
                continue;
            }
            // collect a run of tokens until '{' or '}' or EOL
            let mut run: Vec<String> = Vec::new();
            while i < toks.len() && toks[i] != "{" && toks[i] != "}" {
                run.push(toks[i].clone());
                i += 1;
            }
            if run.is_empty() {
                continue;
            }
            // is the next token '{'? (block opener)
            if i < toks.len() && toks[i] == "{" {
                let kind = run[0].clone();
                let args: Vec<String> = run[1..]
                    .iter()
                    .map(|a| strip_punct(a).to_string())
                    .collect();
                stack.push(Frame {
                    kind,
                    args,
                    line: line_no,
                    block: Block {
                        kind: String::new(),
                        args: vec![],
                        directives: vec![],
                        children: vec![],
                        line: line_no,
                    },
                });
                i += 1; // consume '{'
                continue;
            }
            // plain directive
            let dir = Directive {
                name: strip_punct(&run[0]).to_string(),
                args: run[1..]
                    .iter()
                    .map(|a| strip_punct(a).to_string())
                    .collect(),
            };
            if let Some(parent) = stack.last_mut() {
                parent.block.directives.push(dir);
            } else {
                cfg.top_directives.push(dir);
            }
        }
    }

    if let Some(f) = stack.last() {
        return Err(ParseError::UnclosedBlock {
            kind: f.kind.clone(),
            line: f.line,
        });
    }

    for b in roots {
        match b.kind.as_str() {
            "global_defs" => cfg.global_defs.push(b),
            "vrrp_instance" => cfg.vrrp_instances.push(b),
            "vrrp_sync_group" => cfg.vrrp_sync_groups.push(b),
            "virtual_server" => cfg.virtual_servers.push(b),
            _ => cfg.other.push(b),
        }
    }
    Ok(cfg)
}

// ---------------- semantic helpers ----------------

/// VRRP state of an instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VrrpState {
    Master,
    Backup,
    Fault,
    Unknown,
}

impl VrrpState {
    pub fn parse(s: &str) -> Self {
        match s.to_uppercase().as_str() {
            "MASTER" => Self::Master,
            "BACKUP" => Self::Backup,
            "FAULT" => Self::Fault,
            _ => Self::Unknown,
        }
    }
}

/// Extract the `state` directive of a vrrp_instance block.
pub fn vrrp_state(inst: &Block) -> VrrpState {
    inst.directive("state")
        .map(|d| VrrpState::parse(d.value()))
        .unwrap_or(VrrpState::Unknown)
}

/// Virtual IPs declared in a vrrp_instance (`virtual_ipaddress` child).
pub fn virtual_ips(inst: &Block) -> Vec<String> {
    inst.children_of("virtual_ipaddress")
        .flat_map(|b| b.directives.iter().map(|d| d.name.clone()))
        .collect()
}

/// Real servers of a virtual_server block.
pub fn real_servers(vs: &Block) -> Vec<&Block> {
    vs.children_of("real_server").collect()
}

/// Health-check type of a real_server child block (TCP_CHECK/HTTP_GET/...).
pub fn check_type(rs: &Block) -> Option<&str> {
    rs.children.first().map(|c| c.kind.as_str())
}

/// Validation issues for a parsed config.
#[derive(Debug, Clone, PartialEq)]
pub enum ConfigIssue {
    /// vrrp_instance missing required `state`.
    MissingState { instance: usize },
    /// vrrp_instance missing `virtual_router_id`.
    MissingRouterId { instance: usize },
    /// Duplicate virtual_router_id across instances.
    DuplicateRouterId { vrid: String },
    /// virtual_server with no real_server children.
    EmptyVirtualServer { index: usize },
    /// real_server without weight.
    MissingWeight { server: String },
}

/// Static validation of a parsed keepalived config.
pub fn validate(cfg: &KeepalivedConfig) -> Vec<ConfigIssue> {
    let mut issues = Vec::new();
    let mut vrids: BTreeMap<String, usize> = BTreeMap::new();
    for (i, vi) in cfg.vrrp_instances.iter().enumerate() {
        if vi.directive("state").is_none() {
            issues.push(ConfigIssue::MissingState { instance: i });
        }
        match vi.directive("virtual_router_id") {
            None => issues.push(ConfigIssue::MissingRouterId { instance: i }),
            Some(d) => {
                let v = d.value().to_string();
                if vrids.insert(v.clone(), i).is_some() {
                    issues.push(ConfigIssue::DuplicateRouterId { vrid: v });
                }
            }
        }
    }
    for (i, vs) in cfg.virtual_servers.iter().enumerate() {
        if real_servers(vs).is_empty() {
            issues.push(ConfigIssue::EmptyVirtualServer { index: i });
        }
        for rs in real_servers(vs) {
            let name = rs.args.first().cloned().unwrap_or_default();
            if rs.directive("weight").is_none() {
                issues.push(ConfigIssue::MissingWeight { server: name });
            }
        }
    }
    issues
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONF: &str = "\
global_defs {
  router_id KEEPALIVED
  script_user root
}

vrrp_instance VI_1 {
  state MASTER
  interface eth0
  virtual_router_id 51
  priority 100
  advert_int 1
  authentication {
    auth_type PASS
    auth_pass secret
  }
  virtual_ipaddress {
    192.168.1.10/24
  }
  track_script chk {
    script \"/etc/keepalived/check.sh\"
  }
}

vrrp_sync_group VG1 {
  group VI_1 VI_2
}

virtual_server 10.0.0.1 80 {
  delay_loop 15
  real_server web1 {
    weight 1
    TCP_CHECK {
      connect_port 80
    }
  }
  sorry_server 127.0.0.1 8080 {
    weight 1
  }
}
";

    #[test]
    fn parses_full_config() {
        let cfg = parse(CONF).unwrap();
        assert_eq!(cfg.global_defs.len(), 1);
        assert_eq!(cfg.vrrp_instances.len(), 1);
        assert_eq!(cfg.vrrp_sync_groups.len(), 1);
        assert_eq!(cfg.virtual_servers.len(), 1);

        let vi = &cfg.vrrp_instances[0];
        assert_eq!(vrrp_state(vi), VrrpState::Master);
        assert_eq!(vi.directive("interface").unwrap().value(), "eth0");
        assert_eq!(virtual_ips(vi), vec!["192.168.1.10/24".to_string()]);
        let auth = vi.children_of("authentication").next().unwrap();
        assert_eq!(auth.directive("auth_pass").unwrap().value(), "secret");
        let trk = vi.children_of("track_script").next().unwrap();
        assert_eq!(trk.args, vec!["chk".to_string()]);
        assert_eq!(
            trk.directive("script").unwrap().value(),
            "/etc/keepalived/check.sh"
        );

        let grp = &cfg.vrrp_sync_groups[0];
        assert_eq!(
            grp.directive("group").unwrap().args,
            vec!["VI_1".to_string(), "VI_2".to_string()]
        );

        let vs = &cfg.virtual_servers[0];
        assert_eq!(vs.args, vec!["10.0.0.1".to_string(), "80".to_string()]);
        let rs = real_servers(vs)[0];
        assert_eq!(check_type(rs), Some("TCP_CHECK"));
        let chk = rs.children_of("TCP_CHECK").next().unwrap();
        assert_eq!(chk.directive("connect_port").unwrap().value(), "80");
    }

    #[test]
    fn validate_catches_issues() {
        let cfg = parse(CONF).unwrap();
        // VI_1 has all required fields; virtual_server has weight — clean
        assert!(validate(&cfg).is_empty());

        let bad = parse("vrrp_instance A {\n state MASTER\n virtual_router_id 9\n}\nvrrp_instance B {\n state BACKUP\n virtual_router_id 9\n}\nvirtual_server 1.1.1.1 80 {\n}\n").unwrap();
        let issues = validate(&bad);
        assert!(issues.contains(&ConfigIssue::DuplicateRouterId { vrid: "9".into() }));
        assert!(issues.contains(&ConfigIssue::EmptyVirtualServer { index: 0 }));
        assert!(!issues.contains(&ConfigIssue::MissingRouterId { instance: 1 }));
    }

    #[test]
    fn errors() {
        assert!(matches!(
            parse("}"),
            Err(ParseError::UnbalancedClose { .. })
        ));
        assert!(matches!(
            parse("vrrp_instance X {\n state MASTER\n"),
            Err(ParseError::UnclosedBlock { .. })
        ));
    }

    #[test]
    fn comments_quoted_args() {
        let cfg =
            parse("vrrp_instance V {\n  notify \"Master /path\"\n  state 'BACKUP'\n}\n").unwrap();
        let vi = &cfg.vrrp_instances[0];
        assert_eq!(vrrp_state(vi), VrrpState::Backup);
        assert_eq!(vi.directive("notify").unwrap().args[0], "Master /path");
    }
}
