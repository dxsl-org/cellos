//! Networked & local-remote Git commands: `remote`, `clone`, `fetch`, `pull`, `push`.
//!
//! Uses [`super::transport::GitTransport`] so local paths, Smart HTTP/HTTPS, `git://`,
//! and SSH (`vissh` + KMS) share one negotiation, refspec, fast-forward, and packfile
//! indexing pipeline.

#![cfg_attr(feature = "shell_test", allow(dead_code))]

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use super::cmd::{ancestors, branch_of, out, switch_tree, unknown_option, R};
use super::object::{Oid, Snap};
use super::pack;
use super::protocol::{
    build_receive_request, build_upload_request, parse_receive_response, parse_upload_response,
    RefUpdate, RemoteAd, MAX_HAVES, ZERO_OID,
};
use super::transport::{AuthConfig, GitTransport, LocalTransport, RemoteUrl, RequestFn, Service};
use super::{absolute, join, mkdirs, FileKind, Head, Host, Repo};

/// Runtime transport context passed down from `cmd::run` (local/host-test) or
/// `cmd::run_with_net` (`/bin/cellbox-ssh` foreground worker).
pub enum NetCtx<'a> {
    /// Local filesystem transport only (or host-test TCP in `#[cfg(test)]`).
    LocalOnly,
    /// Bare-metal `/bin/cellbox-ssh` worker with `service-net` TCP/TLS & `vissh` SSH.
    #[cfg(all(not(test), not(feature = "shell_test")))]
    CellosNet(Option<&'a mut terminal_sdk::session::TerminalSession>),
    /// Custom injected transport for host tests (e.g. subprocess `git-upload-pack`).
    #[cfg(test)]
    Injected(&'a mut dyn GitTransport),
    #[cfg(any(test, feature = "shell_test"))]
    #[allow(dead_code)]
    _Phantom(core::marker::PhantomData<&'a ()>),
}

type FetchPlan = (String, Option<String>, Oid, bool);

impl NetCtx<'_> {
    fn exchange(
        &mut self,
        url: &RemoteUrl,
        auth: AuthConfig,
        host: &mut dyn Host,
        service: Service,
        quiet: bool,
        build_request: &mut RequestFn<'_>,
    ) -> Result<Option<Vec<u8>>, String> {
        #[cfg(test)]
        if let NetCtx::Injected(t) = self {
            return t.exchange(host, service, quiet, build_request);
        }
        #[cfg(all(not(test), not(feature = "shell_test")))]
        if let NetCtx::CellosNet(sess) = self {
            return super::transport::exchange_network(
                url,
                auth,
                sess.as_deref_mut(),
                host,
                service,
                quiet,
                build_request,
            );
        }
        match url {
            RemoteUrl::Local { path } => {
                let mut t = LocalTransport { path: path.clone() };
                t.exchange(host, service, quiet, build_request)
            }
            #[cfg(test)]
            _ => super::transport::test_net::exchange_host_tcp(
                url,
                auth,
                host,
                service,
                quiet,
                build_request,
            ),
            #[cfg(not(test))]
            _ => {
                let _ = auth;
                Err(String::from(
                    "fatal: network git commands require an active terminal session",
                ))
            }
        }
    }
}

/// Decide whether `git ARGS` in `cwd` needs the `/bin/cellbox-ssh` network worker Cell.
/// Returns `false` for all local commands, `git remote`, and `clone`/`fetch`/`pull`/`push`
/// targeting local paths or `file://` URLs.
pub fn needs_network_worker(host: &mut dyn Host, cwd: &str, args: &[String]) -> bool {
    let Some((sub, rest)) = args.split_first() else {
        return false;
    };
    let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
    match sub.as_str() {
        "clone" => {
            let Some(url) = first_positional_for_clone(&rest) else {
                return false;
            };
            RemoteUrl::parse(url, cwd).is_ok_and(|u| u.needs_network())
        }
        "fetch" | "pull" | "push" => {
            let Ok(repo) = Repo::discover(host, cwd) else {
                return false;
            };
            let explicit = first_positional_for_transfer(sub, &rest);
            let url_str = match explicit {
                Some(name_or_url) => {
                    match repo.config(host, &format!("remote.{name_or_url}.url")) {
                        Ok(Some(u)) => u,
                        _ => String::from(name_or_url),
                    }
                }
                None => match default_remote_name(host, &repo) {
                    Ok(Some(r)) => match repo.config(host, &format!("remote.{r}.url")) {
                        Ok(Some(u)) => u,
                        _ => return false,
                    },
                    _ => return false,
                },
            };
            RemoteUrl::parse(&url_str, cwd).is_ok_and(|u| u.needs_network())
        }
        _ => false,
    }
}

fn first_positional_for_clone<'a>(args: &[&'a str]) -> Option<&'a str> {
    let mut it = args.iter();
    while let Some(&arg) = it.next() {
        match arg {
            "-b" | "--branch" | "-o" | "--origin" => {
                let _ = it.next();
            }
            "--" => return it.next().copied(),
            a if a.starts_with('-') => {}
            a => return Some(a),
        }
    }
    None
}

fn first_positional_for_transfer<'a>(sub: &str, args: &[&'a str]) -> Option<&'a str> {
    let mut it = args.iter();
    while let Some(&arg) = it.next() {
        match arg {
            "--" => return it.next().copied(),
            a if a.starts_with('-') => {
                if sub == "pull" && (a == "-m" || a == "--message") {
                    let _ = it.next();
                }
            }
            a => return Some(a),
        }
    }
    None
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && !name.starts_with('/')
        && !name.ends_with('/')
        && !name.contains("..")
        && !name.contains("//")
        && !name.bytes().any(|b| {
            b < 0x20
                || b == 0x7f
                || matches!(b, b' ' | b'~' | b'^' | b':' | b'?' | b'*' | b'[' | b'\\')
        })
}

fn default_remote_name(host: &mut dyn Host, repo: &Repo) -> Result<Option<String>, String> {
    if let Ok(head) = repo.head(host) {
        if let Some(branch) = branch_of(&head) {
            if let Some(r) = repo.config(host, &format!("branch.{branch}.remote"))? {
                return Ok(Some(r));
            }
        }
    }
    if repo.config(host, "remote.origin.url")?.is_some() {
        return Ok(Some(String::from("origin")));
    }
    Ok(None)
}

fn resolve_remote_target(
    host: &mut dyn Host,
    repo: &Repo,
    cwd: &str,
    explicit: Option<&str>,
    no_dest_msg: &str,
) -> Result<(Option<String>, String, RemoteUrl), String> {
    if let Some(spec) = explicit {
        if let Some(url_str) = repo.config(host, &format!("remote.{spec}.url"))? {
            let parsed = RemoteUrl::parse(&url_str, cwd)?;
            return Ok((Some(String::from(spec)), url_str, parsed));
        }
        let parsed = RemoteUrl::parse(spec, cwd)?;
        return Ok((None, String::from(spec), parsed));
    }
    let Some(name) = default_remote_name(host, repo)? else {
        return Err(String::from(no_dest_msg));
    };
    let url_str = repo
        .config(host, &format!("remote.{name}.url"))?
        .ok_or_else(|| format!("fatal: '{name}' does not appear to be a git repository"))?;
    let parsed = RemoteUrl::parse(&url_str, cwd)?;
    Ok((Some(name), url_str, parsed))
}

fn collect_haves(host: &mut dyn Host, repo: &mut Repo) -> Result<Vec<Oid>, String> {
    let mut seeds = Vec::new();
    if let Some(h) = repo.head_commit(host)? {
        seeds.push(h);
    }
    for oid in repo.refs(host, "refs/heads/")?.values() {
        seeds.push(*oid);
    }
    for oid in repo.refs(host, "refs/remotes/")?.values() {
        seeds.push(*oid);
    }
    for oid in repo.refs(host, "refs/tags/")?.values() {
        if let Ok(p) = repo.peel(host, oid) {
            seeds.push(p);
        }
    }
    let mut haves = Vec::new();
    let mut seen = BTreeSet::new();
    let mut queue = alloc::collections::VecDeque::new();
    for oid in seeds {
        if seen.insert(oid) {
            queue.push_back(oid);
        }
    }
    while let Some(oid) = queue.pop_front() {
        if haves.len() >= MAX_HAVES {
            break;
        }
        haves.push(oid);
        if let Ok(commit) = repo.read_commit(host, &oid) {
            for p in commit.parents {
                if seen.insert(p) {
                    queue.push_back(p);
                }
            }
        }
    }
    Ok(haves)
}

fn is_ancestor(host: &mut dyn Host, repo: &mut Repo, old: &Oid, new: &Oid) -> Result<bool, String> {
    if old == new {
        return Ok(true);
    }
    if !repo.store.contains(host, old)? {
        return Ok(false);
    }
    Ok(ancestors(host, repo, new)?.contains(old))
}

fn init_repo_skeleton(
    host: &mut dyn Host,
    git_dir: &str,
    branch: &str,
    bare: bool,
) -> Result<(), String> {
    for sub in [
        "objects/info",
        "objects/pack",
        "refs/heads",
        "refs/tags",
        "info",
    ] {
        mkdirs(host, &join(git_dir, sub))?;
    }
    host.write(
        &join(git_dir, "HEAD"),
        format!("ref: refs/heads/{branch}\n").as_bytes(),
    )?;
    let cfg = if bare {
        "[core]\n\trepositoryformatversion = 0\n\tfilemode = false\n\tbare = true\n"
    } else {
        "[core]\n\trepositoryformatversion = 0\n\tfilemode = false\n\tbare = false\n\tlogallrefupdates = true\n"
    };
    host.write(&join(git_dir, "config"), cfg.as_bytes())?;
    host.write(
        &join(git_dir, "description"),
        b"Unnamed repository; edit this file 'description' to name the repository.\n",
    )?;
    Ok(())
}

fn remove_tree_best_effort(host: &mut dyn Host, path: &str) {
    let Some(stat) = host.stat(path) else {
        return;
    };
    if stat.kind != FileKind::Dir {
        let _ = host.remove(path);
        return;
    }
    if let Some(entries) = host.list(path) {
        for (name, _) in entries {
            remove_tree_best_effort(host, &join(path, &name));
        }
    }
    let _ = host.rmdir(path);
}

// ── `git remote` ────────────────────────────────────────────────────────────

pub(super) fn remote(host: &mut dyn Host, repo: &mut Repo, args: &[&str]) -> R {
    match args {
        [] => {
            for (name, _) in repo.remotes(host)? {
                out(host, &format!("{name}\n"));
            }
            Ok(0)
        }
        ["-v"] | ["--verbose"] => {
            for (name, url) in repo.remotes(host)? {
                let push_url = repo
                    .config(host, &format!("remote.{name}.pushurl"))?
                    .unwrap_or_else(|| url.clone());
                out(host, &format!("{name}\t{url} (fetch)\n"));
                out(host, &format!("{name}\t{push_url} (push)\n"));
            }
            Ok(0)
        }
        ["add", rest @ ..] => {
            let mut track_branch: Option<&str> = None;
            let mut pos = Vec::new();
            let mut it = rest.iter();
            while let Some(&arg) = it.next() {
                match arg {
                    "-t" => {
                        track_branch = Some(
                            *it.next()
                                .ok_or("usage: git remote add [-t <branch>] <name> <url>")?,
                        );
                    }
                    a if a.starts_with('-') => return Err(unknown_option("remote add", a)),
                    a => pos.push(a),
                }
            }
            let [name, url] = pos.as_slice() else {
                return Err(String::from(
                    "usage: git remote add [-t <branch>] <name> <url>",
                ));
            };
            if !valid_name(name) {
                return Err(format!("fatal: '{name}' is not a valid remote name"));
            }
            if repo.config(host, &format!("remote.{name}.url"))?.is_some() {
                return Err(format!("error: remote {name} already exists."));
            }
            let fetch_spec = match track_branch {
                Some(b) => format!("+refs/heads/{b}:refs/remotes/{name}/{b}"),
                None => format!("+refs/heads/*:refs/remotes/{name}/*"),
            };
            repo.set_config(host, &format!("remote.{name}.url"), url)?;
            repo.set_config(host, &format!("remote.{name}.fetch"), &fetch_spec)?;
            Ok(0)
        }
        ["remove", name] | ["rm", name] => {
            if !repo.remove_config_section(host, &format!("remote.{name}"))? {
                return Err(format!("error: No such remote: '{name}'"));
            }
            let prefix = format!("refs/remotes/{name}/");
            for short in repo.refs(host, &prefix)?.keys() {
                repo.delete_ref(host, &format!("{prefix}{short}"))?;
            }
            // Clear branch.<b >.remote entries pointing to the deleted remote.
            if let Some(cfg_bytes) = host.read(&join(&repo.git, "config"), 1 << 20)? {
                let text = String::from_utf8_lossy(&cfg_bytes).into_owned();
                let mut branches_to_clean = Vec::new();
                for (k, v) in super::config_list(&text) {
                    if let Some(rest) = k.strip_prefix("branch.") {
                        if let Some(b) = rest.strip_suffix(".remote") {
                            if v == *name {
                                branches_to_clean.push(String::from(b));
                            }
                        }
                    }
                }
                for b in branches_to_clean {
                    repo.unset_config(host, &format!("branch.{b}.remote"))?;
                    repo.unset_config(host, &format!("branch.{b}.merge"))?;
                }
            }
            Ok(0)
        }
        ["rename", old, new] => {
            if !valid_name(new) {
                return Err(format!("fatal: '{new}' is not a valid remote name"));
            }
            let Some(url) = repo.config(host, &format!("remote.{old}.url"))? else {
                return Err(format!("error: No such remote: '{old}'"));
            };
            if repo.config(host, &format!("remote.{new}.url"))?.is_some() {
                return Err(format!("error: remote {new} already exists."));
            }
            let old_fetch = repo
                .config(host, &format!("remote.{old}.fetch"))?
                .unwrap_or_else(|| format!("+refs/heads/*:refs/remotes/{old}/*"));
            let new_fetch = old_fetch.replace(
                &format!("refs/remotes/{old}/"),
                &format!("refs/remotes/{new}/"),
            );
            repo.remove_config_section(host, &format!("remote.{old}"))?;
            repo.set_config(host, &format!("remote.{new}.url"), &url)?;
            repo.set_config(host, &format!("remote.{new}.fetch"), &new_fetch)?;

            let old_prefix = format!("refs/remotes/{old}/");
            for (short, oid) in repo.refs(host, &old_prefix)? {
                repo.write_ref(host, &format!("refs/remotes/{new}/{short}"), &oid)?;
                repo.delete_ref(host, &format!("{old_prefix}{short}"))?;
            }
            if let Some(cfg_bytes) = host.read(&join(&repo.git, "config"), 1 << 20)? {
                let text = String::from_utf8_lossy(&cfg_bytes).into_owned();
                let mut branches = Vec::new();
                for (k, v) in super::config_list(&text) {
                    if let Some(rest) = k.strip_prefix("branch.") {
                        if let Some(b) = rest.strip_suffix(".remote") {
                            if v == *old {
                                branches.push(String::from(b));
                            }
                        }
                    }
                }
                for b in branches {
                    repo.set_config(host, &format!("branch.{b}.remote"), new)?;
                }
            }
            Ok(0)
        }
        ["set-url", name, new_url] => {
            if repo.config(host, &format!("remote.{name}.url"))?.is_none() {
                return Err(format!("error: No such remote '{name}'"));
            }
            repo.set_config(host, &format!("remote.{name}.url"), new_url)?;
            Ok(0)
        }
        ["get-url", name] => {
            let Some(url) = repo.config(host, &format!("remote.{name}.url"))? else {
                return Err(format!("error: No such remote '{name}'"));
            };
            out(host, &format!("{url}\n"));
            Ok(0)
        }
        ["show", name] => {
            let Some(url) = repo.config(host, &format!("remote.{name}.url"))? else {
                return Err(format!("fatal: '{name}' does not appear to be a git repository"));
            };
            let push_url = repo
                .config(host, &format!("remote.{name}.pushurl"))?
                .unwrap_or_else(|| url.clone());
            out(
                host,
                &format!("* remote {name}\n  Fetch URL: {url}\n  Push  URL: {push_url}\n"),
            );
            let tracked = repo.refs(host, &format!("refs/remotes/{name}/"))?;
            if !tracked.is_empty() {
                out(host, "  Remote branches:\n");
                for b in tracked.keys() {
                    if b != "HEAD" {
                        out(host, &format!("    {b}\n"));
                    }
                }
            }
            Ok(0)
        }
        _ => Err(String::from(
            "usage: git remote [-v] | add [-t <branch>] <name> <url> | remove <name> | rename <old> <new> | set-url <name> <url> | get-url <name> | show <name>",
        )),
    }
}

// ── `git clone` ─────────────────────────────────────────────────────────────

pub(super) fn clone(host: &mut dyn Host, cwd: &str, args: &[&str], net: &mut NetCtx<'_>) -> R {
    let mut quiet = false;
    let mut bare = false;
    let mut no_checkout = false;
    let mut branch: Option<String> = None;
    let mut origin = String::from("origin");
    let mut pos = Vec::new();
    let mut it = args.iter();
    while let Some(&arg) = it.next() {
        match arg {
            "-q" | "--quiet" => quiet = true,
            "--bare" => bare = true,
            "-n" | "--no-checkout" => no_checkout = true,
            "-b" | "--branch" => {
                branch = Some(
                    it.next()
                        .ok_or("usage: git clone [-q] [-b <name>] [-o <origin>] [--bare] [-n] <url> [<dir>]")?
                        .to_string(),
                );
            }
            a if a.starts_with("--branch=") => branch = Some(a[9..].to_string()),
            "-o" | "--origin" => {
                origin = it
                    .next()
                    .ok_or("usage: git clone [-o <origin>] <url> [<dir>]")?
                    .to_string();
            }
            a if a.starts_with("--origin=") => origin = a[9..].to_string(),
            "--" => {
                pos.extend(it.copied());
                break;
            }
            a if a.starts_with('-') => return Err(unknown_option("clone", a)),
            a => pos.push(a),
        }
    }
    if pos.is_empty() || pos.len() > 2 {
        return Err(String::from(
            "usage: git clone [-q] [-b <name>] [-o <origin>] [--bare] [-n] <url> [<dir>]",
        ));
    }
    if !valid_name(&origin) {
        return Err(format!("fatal: '{origin}' is not a valid remote name"));
    }
    let raw_url = pos[0];
    let parsed_url = RemoteUrl::parse(raw_url, cwd)?;
    let dir_arg = match pos.get(1) {
        Some(&d) => String::from(d),
        None => {
            let mut base = RemoteUrl::default_clone_dir(raw_url)
                .ok_or_else(|| format!("fatal: cannot derive directory name from '{raw_url}'"))?;
            if bare {
                base.push_str(".git");
            }
            base
        }
    };
    let dest = absolute(cwd, &dir_arg);
    let existed = host.stat(&dest).is_some();
    if existed {
        let is_dir = host.stat(&dest).is_some_and(|s| s.kind == FileKind::Dir);
        if !is_dir || !host.list(&dest).is_some_and(|l| l.is_empty()) {
            return Err(format!(
                "fatal: destination path '{dir_arg}' already exists and is not an empty directory."
            ));
        }
    }
    if !quiet {
        host.err(&format!("Cloning into '{dir_arg}'..."));
    }

    mkdirs(host, &dest)?;
    let result = clone_into(
        host,
        &dest,
        raw_url,
        &parsed_url,
        &origin,
        branch.as_deref(),
        bare,
        no_checkout,
        quiet,
        net,
    );
    if result.is_err() && !existed {
        remove_tree_best_effort(host, &dest);
    }
    result
}

#[allow(clippy::too_many_arguments)]
fn clone_into(
    host: &mut dyn Host,
    dest: &str,
    raw_url: &str,
    parsed_url: &RemoteUrl,
    origin: &str,
    branch_opt: Option<&str>,
    bare: bool,
    no_checkout: bool,
    quiet: bool,
    net: &mut NetCtx<'_>,
) -> R {
    let git_dir = if bare {
        String::from(dest)
    } else {
        join(dest, ".git")
    };
    let initial_branch = branch_opt.unwrap_or("main");
    init_repo_skeleton(host, &git_dir, initial_branch, bare)?;
    let mut repo = Repo {
        store: super::object::Store::new(&git_dir),
        root: String::from(dest),
        git: git_dir,
        prefix: String::new(),
    };
    // Store the canonical local path for local remotes, or the user-supplied URL for network remotes.
    let stored_url = match parsed_url {
        RemoteUrl::Local { path } => path.as_str(),
        _ => raw_url,
    };
    repo.set_config(host, &format!("remote.{origin}.url"), stored_url)?;
    if bare {
        repo.set_config(host, &format!("remote.{origin}.fetch"), "+refs/*:refs/*")?;
    } else {
        repo.set_config(
            host,
            &format!("remote.{origin}.fetch"),
            &format!("+refs/heads/*:refs/remotes/{origin}/*"),
        )?;
    }

    let auth = AuthConfig::from_host(host, Some(&repo), Some(origin));
    let mut captured_ad: Option<RemoteAd> = None;
    let mut sideband = false;
    let resp = net.exchange(
        parsed_url,
        auth,
        host,
        Service::UploadPack,
        quiet,
        &mut |_host, ad| {
            captured_ad = Some(ad.clone());
            let mut wants = Vec::new();
            for (name, oid) in &ad.refs {
                if name == "HEAD"
                    || name.starts_with("refs/heads/")
                    || name.starts_with("refs/tags/")
                {
                    wants.push(*oid);
                }
            }
            if wants.is_empty() {
                return Ok(None);
            }
            let (req, sb) = build_upload_request(ad, &wants, &[]);
            sideband = sb;
            Ok(Some(req))
        },
    )?;

    let ad = captured_ad.unwrap_or_default();
    let Some(resp_bytes) = resp else {
        if !quiet {
            host.err("warning: You appear to have cloned an empty repository.");
        }
        return Ok(0);
    };

    let pack_bytes = parse_upload_response(&resp_bytes, sideband, |msg| {
        if !quiet {
            host.err(&format!("remote: {msg}"));
        }
    })?;
    pack::ingest_pack(&mut repo.store, host, &pack_bytes)?;

    // Record refs.
    for (name, oid) in &ad.refs {
        if let Some(b) = name.strip_prefix("refs/heads/") {
            if bare {
                repo.write_ref(host, name, oid)?;
            } else {
                repo.write_ref(host, &format!("refs/remotes/{origin}/{b}"), oid)?;
            }
        } else if name.starts_with("refs/tags/") {
            repo.write_ref(host, name, oid)?;
        }
    }

    let default_branch = ad.default_branch();
    if !bare {
        if let Some(ref def) = default_branch {
            let sym = join(&repo.git, &format!("refs/remotes/{origin}/HEAD"));
            mkdirs(host, &sym[..sym.rfind('/').unwrap_or(0)])?;
            host.write(
                &sym,
                format!("ref: refs/remotes/{origin}/{def}\n").as_bytes(),
            )?;
        }
    }

    let target_branch = match branch_opt {
        Some(wanted) => {
            if ad.ref_oid(&format!("refs/heads/{wanted}")).is_some() {
                Some(String::from(wanted))
            } else if let Some(tag_oid) = ad.ref_oid(&format!("refs/tags/{wanted}")) {
                // Detached checkout at tag when `-b <tag>` is given.
                let commit_oid = repo.peel(host, &tag_oid)?;
                repo.set_head(host, &Head::Detached(commit_oid))?;
                if !bare && !no_checkout {
                    let target_snap = repo.snap(host, &commit_oid)?;
                    switch_tree(host, &mut repo, &Snap::new(), &target_snap, "checkout")?;
                }
                return Ok(0);
            } else {
                return Err(format!(
                    "fatal: Remote branch {wanted} not found in upstream {origin}"
                ));
            }
        }
        None => default_branch,
    };

    if let Some(ref b) = target_branch {
        let oid = ad
            .ref_oid(&format!("refs/heads/{b}"))
            .ok_or_else(|| format!("fatal: missing branch '{b}' in remote"))?;
        repo.set_head(host, &Head::Branch(format!("refs/heads/{b}")))?;
        if !bare {
            repo.write_ref(host, &format!("refs/heads/{b}"), &oid)?;
            repo.set_config(host, &format!("branch.{b}.remote"), origin)?;
            repo.set_config(
                host,
                &format!("branch.{b}.merge"),
                &format!("refs/heads/{b}"),
            )?;
            if !no_checkout {
                let target_snap = repo.snap(host, &oid)?;
                switch_tree(host, &mut repo, &Snap::new(), &target_snap, "checkout")?;
            }
        }
    }
    Ok(0)
}

// ── `git fetch` ─────────────────────────────────────────────────────────────

pub(super) struct FetchOutcome {
    pub merge_target: Option<Oid>,
    pub merge_label: Option<String>,
}

pub(super) fn fetch(
    host: &mut dyn Host,
    repo: &mut Repo,
    cwd: &str,
    args: &[&str],
    net: &mut NetCtx<'_>,
) -> R {
    fetch_inner(host, repo, cwd, args, net).map(|_| 0)
}

pub(super) fn fetch_inner(
    host: &mut dyn Host,
    repo: &mut Repo,
    cwd: &str,
    args: &[&str],
    net: &mut NetCtx<'_>,
) -> Result<FetchOutcome, String> {
    let mut quiet = false;
    let mut prune = false;
    let mut fetch_tags = false;
    let mut force = false;
    let mut pos = Vec::new();
    for &arg in args {
        match arg {
            "-q" | "--quiet" => quiet = true,
            "-p" | "--prune" => prune = true,
            "-t" | "--tags" => fetch_tags = true,
            "-f" | "--force" => force = true,
            a if a.starts_with('-') => return Err(unknown_option("fetch", a)),
            a => pos.push(a),
        }
    }
    let explicit_remote = pos.first().copied();
    let refspecs: &[&str] = if pos.len() > 1 { &pos[1..] } else { &[] };
    let (remote_name, _url_str, parsed_url) = resolve_remote_target(
        host,
        repo,
        cwd,
        explicit_remote,
        "fatal: No remote repository specified.",
    )?;
    let display = parsed_url.display();
    let auth = AuthConfig::from_host(host, Some(repo), remote_name.as_deref());
    let haves = collect_haves(host, repo)?;

    let mut captured_ad: Option<RemoteAd> = None;
    let mut planned: Vec<(String, Option<String>, Oid, bool)> = Vec::new();
    let mut sideband = false;

    let resp = net.exchange(
        &parsed_url,
        auth,
        host,
        Service::UploadPack,
        quiet,
        &mut |host, ad| {
            captured_ad = Some(ad.clone());
            planned = plan_fetch_refs(ad, remote_name.as_deref(), refspecs, fetch_tags, force)?;
            let mut wants = Vec::new();
            for (_, _, oid, _) in &planned {
                if !repo.store.contains(host, oid)? {
                    wants.push(*oid);
                }
            }
            if wants.is_empty() {
                return Ok(None);
            }
            let (req, sb) = build_upload_request(ad, &wants, &haves);
            sideband = sb;
            Ok(Some(req))
        },
    )?;

    if let Some(resp_bytes) = resp {
        let pack_bytes = parse_upload_response(&resp_bytes, sideband, |msg| {
            if !quiet {
                host.err(&format!("remote: {msg}"));
            }
        })?;
        pack::ingest_pack(&mut repo.store, host, &pack_bytes)?;
    }

    let ad = captured_ad.unwrap_or_default();
    let mut printed_header = false;
    let mut report_line = |host: &mut dyn Host, line: &str| {
        if !quiet {
            if !printed_header {
                host.err(&format!("From {display}"));
                printed_header = true;
            }
            host.err(line);
        }
    };

    let mut fetch_head_lines = String::new();
    let mut merge_target = None;
    let mut merge_label = None;

    for (src_ref, dst_opt, new_oid, allow_force) in &planned {
        let short_src = src_ref
            .strip_prefix("refs/heads/")
            .or_else(|| src_ref.strip_prefix("refs/tags/"))
            .unwrap_or(src_ref);
        if let Some(dst_ref) = dst_opt {
            let short_dst = dst_ref
                .strip_prefix("refs/remotes/")
                .or_else(|| dst_ref.strip_prefix("refs/heads/"))
                .or_else(|| dst_ref.strip_prefix("refs/tags/"))
                .unwrap_or(dst_ref);
            let old = repo.resolve_ref(host, dst_ref)?;
            match old {
                None => {
                    repo.write_ref(host, dst_ref, new_oid)?;
                    let kind = if src_ref.starts_with("refs/tags/") {
                        "new tag"
                    } else {
                        "new branch"
                    };
                    report_line(
                        host,
                        &format!(" * [{kind}]         {short_src:<16} -> {short_dst}"),
                    );
                }
                Some(old_oid) if old_oid == *new_oid => {}
                Some(old_oid) => {
                    let ff = is_ancestor(host, repo, &old_oid, new_oid)?;
                    if ff {
                        repo.write_ref(host, dst_ref, new_oid)?;
                        report_line(
                            host,
                            &format!(
                                "   {}..{}  {short_src:<16} -> {short_dst}",
                                old_oid.short(),
                                new_oid.short()
                            ),
                        );
                    } else if *allow_force {
                        repo.write_ref(host, dst_ref, new_oid)?;
                        report_line(
                            host,
                            &format!(
                                " + {}...{} {short_src:<16} -> {short_dst} (forced update)",
                                old_oid.short(),
                                new_oid.short()
                            ),
                        );
                    } else {
                        report_line(
                            host,
                            &format!(" ! [rejected]        {short_src:<16} -> {short_dst} (non-fast-forward)"),
                        );
                        continue;
                    }
                }
            }
        }
        let is_merge_cand = !refspecs.is_empty() && merge_target.is_none();
        if is_merge_cand {
            merge_target = Some(*new_oid);
            merge_label = Some(format!("branch '{short_src}' of {display}"));
            fetch_head_lines.push_str(&format!(
                "{}\t\tbranch '{short_src}' of {display}\n",
                new_oid.hex()
            ));
        } else {
            fetch_head_lines.push_str(&format!(
                "{}\tnot-for-merge\t'{short_src}' of {display}\n",
                new_oid.hex()
            ));
        }
    }

    if prune {
        if let Some(ref rname) = remote_name {
            let prefix = format!("refs/remotes/{rname}/");
            let remote_heads: BTreeSet<&str> = ad
                .refs
                .iter()
                .filter_map(|(n, _)| n.strip_prefix("refs/heads/"))
                .collect();
            for short in repo.refs(host, &prefix)?.keys() {
                if short != "HEAD" && !remote_heads.contains(short.as_str()) {
                    repo.delete_ref(host, &format!("{prefix}{short}"))?;
                    report_line(
                        host,
                        &format!(" - [deleted]         (none)           -> {rname}/{short}"),
                    );
                }
            }
        }
    }

    if !fetch_head_lines.is_empty() {
        host.write(&join(&repo.git, "FETCH_HEAD"), fetch_head_lines.as_bytes())?;
    }
    Ok(FetchOutcome {
        merge_target,
        merge_label,
    })
}

fn plan_fetch_refs(
    ad: &RemoteAd,
    remote_name: Option<&str>,
    refspecs: &[&str],
    fetch_tags: bool,
    force: bool,
) -> Result<Vec<FetchPlan>, String> {
    let mut planned = Vec::new();
    if refspecs.is_empty() {
        for (name, oid) in &ad.refs {
            if let Some(b) = name.strip_prefix("refs/heads/") {
                let dst = remote_name.map(|r| format!("refs/remotes/{r}/{b}"));
                planned.push((name.clone(), dst, *oid, true));
            }
        }
        // Auto-follow tags (and all tags when `-t`/`--tags` is set).
        let has_heads = ad.refs.iter().any(|(n, _)| n.starts_with("refs/heads/"));
        for (name, oid) in &ad.refs {
            if name.starts_with("refs/tags/") && (fetch_tags || has_heads) {
                planned.push((name.clone(), Some(name.clone()), *oid, force));
            }
        }
        return Ok(planned);
    }

    for &spec in refspecs {
        let (spec_force, body) = match spec.strip_prefix('+') {
            Some(rest) => (true, rest),
            None => (force, spec),
        };
        let (src, dst) = match body.split_once(':') {
            Some((s, d)) => (s, Some(d)),
            None => (body, None),
        };
        let resolved_src = resolve_remote_ref_name(ad, src)
            .ok_or_else(|| format!("fatal: couldn't find remote ref {src}"))?;
        let oid = ad
            .ref_oid(&resolved_src)
            .ok_or_else(|| format!("fatal: couldn't find remote ref {src}"))?;
        let resolved_dst = match dst {
            Some("") => None,
            Some(d) => Some(if d.starts_with("refs/") {
                String::from(d)
            } else {
                format!("refs/heads/{d}")
            }),
            None => remote_name.and_then(|r| {
                resolved_src
                    .strip_prefix("refs/heads/")
                    .map(|b| format!("refs/remotes/{r}/{b}"))
            }),
        };
        planned.push((resolved_src, resolved_dst, oid, spec_force));
    }
    Ok(planned)
}

fn resolve_remote_ref_name(ad: &RemoteAd, spec: &str) -> Option<String> {
    [
        String::from(spec),
        format!("refs/heads/{spec}"),
        format!("refs/tags/{spec}"),
    ]
    .into_iter()
    .find(|candidate| ad.ref_oid(candidate).is_some())
}

// ── `git pull` ──────────────────────────────────────────────────────────────

pub(super) fn pull(
    host: &mut dyn Host,
    repo: &mut Repo,
    cwd: &str,
    args: &[&str],
    net: &mut NetCtx<'_>,
) -> R {
    let mut quiet = false;
    let mut ff_mode: Option<&str> = None;
    let mut rebase_opt: Option<bool> = None;
    let mut pos = Vec::new();
    for &arg in args {
        match arg {
            "-q" | "--quiet" => quiet = true,
            "--ff" => ff_mode = Some("--ff"),
            "--ff-only" => ff_mode = Some("--ff-only"),
            "--no-ff" => ff_mode = Some("--no-ff"),
            "-r" | "--rebase" => rebase_opt = Some(true),
            "--no-rebase" => rebase_opt = Some(false),
            a if a.starts_with('-') => return Err(unknown_option("pull", a)),
            a => pos.push(a),
        }
    }

    if !repo.merge_heads(host)?.is_empty() {
        return Err(String::from(
            "fatal: You have not concluded your merge (MERGE_HEAD exists).",
        ));
    }
    if repo.in_rebase(host) {
        return Err(String::from(
            "fatal: You are in the middle of a rebase; finish or abort it before pulling.",
        ));
    }

    let mut fetch_args = Vec::new();
    if quiet {
        fetch_args.push("-q");
    }
    fetch_args.extend(pos.iter().copied());
    let outcome = fetch_inner(host, repo, cwd, &fetch_args, net)?;

    // Determine target commit to integrate.
    let (target_spec, target_oid) = if let Some(oid) = outcome.merge_target {
        (oid.hex(), oid)
    } else {
        let head = repo.head(host)?;
        let branch = branch_of(&head).ok_or_else(|| {
            String::from("You are not currently on a branch.\nPlease specify which branch you want to merge with.")
        })?;
        let remote = match pos.first() {
            Some(&r) => String::from(r),
            None => repo
                .config(host, &format!("branch.{branch}.remote"))?
                .ok_or_else(|| {
                    String::from(
                        "There is no tracking information for the current branch.\nPlease specify which branch you want to merge with.\n\n    git pull <remote> <branch>",
                    )
                })?,
        };
        let merge_ref = repo
            .config(host, &format!("branch.{branch}.merge"))?
            .ok_or_else(|| {
                format!(
                    "There is no tracking information for the current branch.\n    git pull {remote} <branch>"
                )
            })?;
        let short = merge_ref.strip_prefix("refs/heads/").unwrap_or(&merge_ref);
        let tracking = format!("refs/remotes/{remote}/{short}");
        let oid = repo
            .resolve_ref(host, &tracking)?
            .ok_or_else(|| format!("fatal: could not resolve upstream '{remote}/{short}'"))?;
        (format!("{remote}/{short}"), oid)
    };
    let _ = outcome.merge_label;

    // Unborn HEAD: fast-forward directly into the new branch and check out tree.
    if repo.head_commit(host)?.is_none() {
        repo.advance_head(host, &target_oid)?;
        let target_snap = repo.snap(host, &target_oid)?;
        switch_tree(host, repo, &Snap::new(), &target_snap, "pull")?;
        if !quiet {
            out(host, &format!("Fast-forward to {}\n", target_oid.short()));
        }
        return Ok(0);
    }

    let use_rebase = match rebase_opt {
        Some(v) => v,
        None => repo
            .config(host, "pull.rebase")?
            .is_some_and(|v| v.eq_ignore_ascii_case("true")),
    };
    if use_rebase {
        super::rebase::rebase(host, repo, &[target_spec.as_str()])
    } else {
        let mut merge_args = Vec::new();
        if let Some(flag) = ff_mode {
            merge_args.push(flag);
        }
        merge_args.push(target_spec.as_str());
        super::merge::merge(host, repo, &merge_args)
    }
}

// ── `git push` ──────────────────────────────────────────────────────────────

pub(super) fn push(
    host: &mut dyn Host,
    repo: &mut Repo,
    cwd: &str,
    args: &[&str],
    net: &mut NetCtx<'_>,
) -> R {
    let mut quiet = false;
    let mut force = false;
    let mut set_upstream = false;
    let mut push_tags = false;
    let mut delete = false;
    let mut pos = Vec::new();
    for &arg in args {
        match arg {
            "-q" | "--quiet" => quiet = true,
            "-f" | "--force" => force = true,
            "-u" | "--set-upstream" => set_upstream = true,
            "--tags" => push_tags = true,
            "-d" | "--delete" => delete = true,
            a if a.starts_with('-') => return Err(unknown_option("push", a)),
            a => pos.push(a),
        }
    }

    let explicit_remote = pos.first().copied();
    let refspecs: &[&str] = if pos.len() > 1 { &pos[1..] } else { &[] };
    let (remote_name, _url_str, parsed_url) = resolve_remote_target(
        host,
        repo,
        cwd,
        explicit_remote,
        "fatal: No configured push destination.\nEither specify the URL from the command-line or configure a remote repository using\n\n    git remote add <name> <url>\n\nand then push using the remote name\n\n    git push <name>",
    )?;
    let display = parsed_url.display();

    // Expand requested updates `(local_label, dst_ref, new_oid, allow_force)`.
    let desired = resolve_push_specs(host, repo, refspecs, push_tags, delete, force)?;
    if desired.is_empty() {
        if !quiet {
            host.err("Everything up-to-date");
        }
        return Ok(0);
    }

    let auth = AuthConfig::from_host(host, Some(repo), remote_name.as_deref());
    let mut updates_sent: Vec<(String, RefUpdate, bool)> = Vec::new();
    let mut rejected_local: Vec<(String, String, &'static str)> = Vec::new();
    let mut sideband = false;

    let resp = net.exchange(
        &parsed_url,
        auth,
        host,
        Service::ReceivePack,
        quiet,
        &mut |host, ad| {
            updates_sent.clear();
            rejected_local.clear();
            let mut new_tips = Vec::new();
            for (src_label, dst_ref, new_oid, allow_force) in &desired {
                let old_oid = ad.ref_oid(dst_ref).unwrap_or(ZERO_OID);
                if old_oid == *new_oid {
                    continue;
                }
                if old_oid != ZERO_OID && *new_oid != ZERO_OID && !*allow_force {
                    let ff = is_ancestor(host, repo, &old_oid, new_oid)?;
                    if !ff {
                        rejected_local.push((
                            src_label.clone(),
                            dst_ref.clone(),
                            "non-fast-forward",
                        ));
                        continue;
                    }
                }
                if *new_oid != ZERO_OID {
                    new_tips.push(*new_oid);
                }
                updates_sent.push((
                    src_label.clone(),
                    RefUpdate {
                        old: old_oid,
                        new: *new_oid,
                        refname: dst_ref.clone(),
                    },
                    *allow_force,
                ));
            }
            if !rejected_local.is_empty() {
                return Ok(None);
            }
            if updates_sent.is_empty() {
                return Ok(None);
            }
            let wire_updates: Vec<RefUpdate> =
                updates_sent.iter().map(|(_, u, _)| u.clone()).collect();
            let needs_pack = wire_updates.iter().any(|u| u.new != ZERO_OID);
            let pack_bytes = if needs_pack {
                let remote_haves: Vec<Oid> = ad.refs.iter().map(|(_, o)| *o).collect();
                let missing = repo
                    .store
                    .reachable_missing(host, &new_tips, &remote_haves)?;
                Some(pack::build_pack(&mut repo.store, host, &missing)?)
            } else {
                None
            };
            let (req, sb) = build_receive_request(ad, &wire_updates, pack_bytes.as_deref())?;
            sideband = sb;
            Ok(Some(req))
        },
    )?;

    if !rejected_local.is_empty() {
        host.err(&format!("To {display}"));
        for (src, dst, why) in &rejected_local {
            let short_dst = dst.strip_prefix("refs/heads/").unwrap_or(dst);
            host.err(&format!(
                " ! [rejected]        {src} -> {short_dst} ({why})"
            ));
        }
        return Err(format!(
            "error: failed to push some refs to '{display}'\nhint: Updates were rejected because the remote contains work that you do not\nhint: have locally. Run 'git pull' before pushing again (or use '--force')."
        ));
    }

    let Some(resp_bytes) = resp else {
        if set_upstream {
            apply_upstream(host, repo, remote_name.as_deref(), &desired)?;
        }
        if !quiet {
            host.err("Everything up-to-date");
        }
        return Ok(0);
    };

    let statuses = parse_receive_response(&resp_bytes, sideband, |msg| {
        if !quiet {
            host.err(&format!("remote: {msg}"));
        }
    })?;
    let status_map: BTreeMap<String, Option<String>> = statuses.into_iter().collect();

    if !quiet {
        host.err(&format!("To {display}"));
    }
    let mut had_error = false;
    for (src_label, u, forced) in &updates_sent {
        let short_dst = u
            .refname
            .strip_prefix("refs/heads/")
            .or_else(|| u.refname.strip_prefix("refs/tags/"))
            .unwrap_or(&u.refname);
        match status_map.get(&u.refname) {
            Some(Some(reason)) => {
                had_error = true;
                host.err(&format!(
                    " ! [remote rejected] {src_label} -> {short_dst} ({reason})"
                ));
            }
            _ => {
                // Update local remote-tracking ref for branches pushed to a named remote.
                if let (Some(ref rname), Some(b)) =
                    (&remote_name, u.refname.strip_prefix("refs/heads/"))
                {
                    let tracking = format!("refs/remotes/{rname}/{b}");
                    if u.new == ZERO_OID {
                        let _ = repo.delete_ref(host, &tracking);
                    } else {
                        let _ = repo.write_ref(host, &tracking, &u.new);
                    }
                }
                if !quiet {
                    if u.new == ZERO_OID {
                        host.err(&format!(" - [deleted]         {short_dst}"));
                    } else if u.old == ZERO_OID {
                        let kind = if u.refname.starts_with("refs/tags/") {
                            "new tag"
                        } else {
                            "new branch"
                        };
                        host.err(&format!(" * [{kind}]         {src_label} -> {short_dst}"));
                    } else if *forced {
                        host.err(&format!(
                            " + {}...{} {src_label} -> {short_dst} (forced update)",
                            u.old.short(),
                            u.new.short()
                        ));
                    } else {
                        host.err(&format!(
                            "   {}..{}  {src_label} -> {short_dst}",
                            u.old.short(),
                            u.new.short()
                        ));
                    }
                }
            }
        }
    }

    if had_error {
        return Err(format!("error: failed to push some refs to '{display}'"));
    }
    if set_upstream {
        apply_upstream(host, repo, remote_name.as_deref(), &desired)?;
    }
    Ok(0)
}

fn apply_upstream(
    host: &mut dyn Host,
    repo: &Repo,
    remote_name: Option<&str>,
    desired: &[(String, String, Oid, bool)],
) -> Result<(), String> {
    let Some(rname) = remote_name else {
        return Ok(());
    };
    for (src_label, dst_ref, new_oid, _) in desired {
        if *new_oid == ZERO_OID || !dst_ref.starts_with("refs/heads/") {
            continue;
        }
        let local_branch = src_label.strip_prefix("refs/heads/").unwrap_or(src_label);
        if repo
            .resolve_ref(host, &format!("refs/heads/{local_branch}"))?
            .is_some()
        {
            repo.set_config(host, &format!("branch.{local_branch}.remote"), rname)?;
            repo.set_config(host, &format!("branch.{local_branch}.merge"), dst_ref)?;
        }
    }
    Ok(())
}

fn resolve_push_specs(
    host: &mut dyn Host,
    repo: &mut Repo,
    refspecs: &[&str],
    push_tags: bool,
    delete: bool,
    force: bool,
) -> Result<Vec<(String, String, Oid, bool)>, String> {
    let mut out = Vec::new();
    if delete {
        if refspecs.is_empty() {
            return Err(String::from("fatal: --delete requires at least one ref"));
        }
        for &name in refspecs {
            let dst = if name.starts_with("refs/") {
                String::from(name)
            } else if repo
                .resolve_ref(host, &format!("refs/tags/{name}"))?
                .is_some()
                && repo
                    .resolve_ref(host, &format!("refs/heads/{name}"))?
                    .is_none()
            {
                format!("refs/tags/{name}")
            } else {
                format!("refs/heads/{name}")
            };
            out.push((String::from("(delete)"), dst, ZERO_OID, true));
        }
        return Ok(out);
    }

    if push_tags {
        for (name, oid) in repo.refs(host, "refs/tags/")? {
            out.push((name.clone(), format!("refs/tags/{name}"), oid, force));
        }
        if refspecs.is_empty() {
            return Ok(out);
        }
    }

    if refspecs.is_empty() {
        let head = repo.head(host)?;
        let branch = branch_of(&head).ok_or_else(|| {
            String::from("fatal: You are not currently on a branch (detached HEAD).")
        })?;
        let oid = repo
            .head_commit(host)?
            .ok_or_else(|| format!("error: src refspec {branch} does not match any"))?;
        let dst = repo
            .config(host, &format!("branch.{branch}.merge"))?
            .unwrap_or_else(|| format!("refs/heads/{branch}"));
        out.push((String::from(branch), dst, oid, force));
        return Ok(out);
    }

    for &spec in refspecs {
        let (spec_force, body) = match spec.strip_prefix('+') {
            Some(rest) => (true, rest),
            None => (force, spec),
        };
        if let Some((src, dst)) = body.split_once(':') {
            if src.is_empty() {
                if dst.is_empty() {
                    return Err(String::from("fatal: invalid empty refspec ':'"));
                }
                let full_dst = if dst.starts_with("refs/") {
                    String::from(dst)
                } else {
                    format!("refs/heads/{dst}")
                };
                out.push((String::from("(delete)"), full_dst, ZERO_OID, true));
                continue;
            }
            let (label, oid) = resolve_local_push_src(host, repo, src)?;
            let full_dst = if dst.starts_with("refs/") {
                String::from(dst)
            } else {
                format!("refs/heads/{dst}")
            };
            out.push((label, full_dst, oid, spec_force));
        } else {
            let (label, oid, full_dst) = resolve_local_push_single(host, repo, body)?;
            out.push((label, full_dst, oid, spec_force));
        }
    }
    Ok(out)
}

fn resolve_local_push_src(
    host: &mut dyn Host,
    repo: &mut Repo,
    src: &str,
) -> Result<(String, Oid), String> {
    if src == "HEAD" {
        let head = repo.head(host)?;
        let oid = repo
            .head_commit(host)?
            .ok_or_else(|| String::from("error: src refspec HEAD does not match any"))?;
        let label = branch_of(&head).unwrap_or("HEAD").to_string();
        return Ok((label, oid));
    }
    for prefix in ["refs/heads/", "refs/tags/", ""] {
        let full = format!("{prefix}{src}");
        if full.starts_with("refs/") {
            if let Some(oid) = repo.resolve_ref(host, &full)? {
                return Ok((String::from(src), oid));
            }
        }
    }
    let oid = repo
        .rev(host, src)
        .map_err(|_| format!("error: src refspec {src} does not match any"))?;
    Ok((String::from(src), oid))
}

fn resolve_local_push_single(
    host: &mut dyn Host,
    repo: &mut Repo,
    spec: &str,
) -> Result<(String, Oid, String), String> {
    if spec == "HEAD" {
        let head = repo.head(host)?;
        let branch = branch_of(&head).ok_or_else(|| {
            String::from("fatal: cannot push detached HEAD without destination ref")
        })?;
        let oid = repo
            .head_commit(host)?
            .ok_or_else(|| String::from("error: src refspec HEAD does not match any"))?;
        return Ok((String::from(branch), oid, format!("refs/heads/{branch}")));
    }
    if let Some(oid) = repo.resolve_ref(host, &format!("refs/heads/{spec}"))? {
        return Ok((String::from(spec), oid, format!("refs/heads/{spec}")));
    }
    if let Some(oid) = repo.resolve_ref(host, &format!("refs/tags/{spec}"))? {
        return Ok((String::from(spec), oid, format!("refs/tags/{spec}")));
    }
    if spec.starts_with("refs/") {
        if let Some(oid) = repo.resolve_ref(host, spec)? {
            return Ok((String::from(spec), oid, String::from(spec)));
        }
    }
    Err(format!("error: src refspec {spec} does not match any"))
}
