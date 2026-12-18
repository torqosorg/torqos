//! A project's micro-VM (ADR-062 2): how `torq-project-vm` starts it. One system for every project (the guest,
//! modules/agent-guest.nix, described in /etc/torq/agent-guest.json); what differs is given at the start: the
//! project's folder (shared by virtiofs, and its path, as the systemd credential `torq.folder`, at which the guest
//! mounts it), the place its own disks and sockets are kept, its memory and its processors.
//!
//! Pure: the programs' arguments, from what they are given. The launcher (src/project/main.rs) runs them.

use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};

/// The guest, as modules/agent-guest.nix writes it.
#[derive(Debug, Clone, PartialEq)]
pub struct Guest {
    pub kernel: String,
    pub initrd: String,
    pub cmdline: String,
    /// Its own disks: each file's name in the state folder, its file system's label, its size in MiB.
    pub volumes: Vec<Volume>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Volume {
    pub image: String,
    pub label: String,
    pub size_mib: u64,
}

impl Guest {
    /// From /etc/torq/agent-guest.json's text.
    pub fn parse(json: &str) -> Result<Guest> {
        let v: serde_json::Value = serde_json::from_str(json).context("the guest's description is not JSON")?;
        let s = |k: &str| v[k].as_str().map(String::from).with_context(|| format!("the guest's description has no {k}"));
        let volumes = v["volumes"]
            .as_array()
            .context("the guest's description has no volumes")?
            .iter()
            .map(|x| {
                let image = x["image"].as_str().context("a volume without its file")?;
                // A file's name in the state folder, nothing more.
                if image.is_empty() || image.contains('/') || image.starts_with('.') {
                    bail!("{image:?}: not a file's name");
                }
                Ok(Volume { image: image.into(), label: x["label"].as_str().context("a volume without its label")?.into(), size_mib: x["size"].as_u64().context("a volume without its size")? })
            })
            .collect::<Result<_>>()?;
        Ok(Guest { kernel: s("kernel")?, initrd: s("initrd")?, cmdline: s("cmdline")?, volumes })
    }
}

/// What one start of a project's VM is given.
#[derive(Debug, Clone, PartialEq)]
pub struct Start {
    /// The project's folder, as its person's projects file names it (absolute, in its plain form).
    pub folder: String,
    /// Where virtiofsd finds it on the host: the folder itself, or where root bound it for the VM's unit
    /// (/run/torq-project-vm/folder: torq-project-prepare).
    pub share: String,
    /// The store the guest is given, read-only: the host's, /nix/store (a test's build gives a copy of the guest's
    /// closure in one folder: a build's /nix/store is many mounts, which virtiofsd's sandbox does not carry).
    pub store: String,
    /// Where its disks and sockets are kept (the projects' account's own: /var/lib/torq-project-<person>/<project>).
    pub state: PathBuf,
    pub memory_mib: u64,
    /// The model proxy's socket for projects (ADR-062 4), which the guest's port `PROXY_PORT` reaches: none, no way out.
    pub proxy: Option<String>,
    /// The public half of this start's session key (ADR-062 10), given to the guest as the credential `torq.ssh`: the
    /// only way into its sshd.
    pub ssh_key: Option<String>,
    pub cpus: u32,
}

/// The sockets, in the state folder: the two shares', the VM's vsock and its API.
pub const STORE_SOCKET: &str = "store.sock";
pub const PROJECT_SOCKET: &str = "project.sock";
pub const VSOCK: &str = "vsock.sock";
pub const API: &str = "api.sock";
/// The guest's port for the model proxy: where cloud-hypervisor connects for it, `<VSOCK>_<port>`, is linked to the
/// proxy's socket for projects.
pub const PROXY_PORT: u32 = 7801;

impl Start {
    fn at(&self, name: &str) -> String {
        self.state.join(name).display().to_string()
    }

    /// virtiofsd's arguments for the host's store (read-only) and for the project's folder. Each in its own
    /// namespace sandbox (virtiofsd's default, said here): it serves its folder and nothing above it, so that one
    /// project's VM never reaches another project's folder, which the same account (the person's projects') may also read.
    pub fn virtiofsd(&self) -> [Vec<String>; 2] {
        let common = |socket: &str, dir: &str| vec![format!("--socket-path={}", self.at(socket)), format!("--shared-dir={dir}"), "--sandbox=namespace".into(), "--cache=auto".into()];
        let mut store = common(STORE_SOCKET, &self.store);
        store.push("--readonly".into());
        [store, common(PROJECT_SOCKET, &self.share)]
    }

    /// The systemd credentials the guest is given (through SMBIOS: cloud-hypervisor's `oem_strings`), each in base64 so
    /// that any folder's name, and a key's spaces, pass: the folder's path, and this start's session key.
    pub fn credentials(&self) -> Vec<String> {
        let mut c = vec![format!("io.systemd.credential.binary:torq.folder={}", base64(self.folder.as_bytes()))];
        if let Some(key) = &self.ssh_key {
            c.push(format!("io.systemd.credential.binary:torq.ssh={}", base64(key.as_bytes())));
        }
        c
    }

    /// cloud-hypervisor's arguments for `guest`.
    pub fn cloud_hypervisor(&self, guest: &Guest) -> Vec<String> {
        let mut a: Vec<String> = vec![
            "--cpus".into(),
            format!("boot={}", self.cpus),
            "--kernel".into(),
            guest.kernel.clone(),
            "--initramfs".into(),
            guest.initrd.clone(),
            "--cmdline".into(),
            guest.cmdline.clone(),
            "--seccomp".into(),
            "true".into(),
            // Shared: virtiofsd maps the guest's memory.
            "--memory".into(),
            format!("shared=on,size={}M", self.memory_mib),
            // The folder's path, in base64: any folder's name passes, commas and spaces included.
            "--platform".into(),
            format!("oem_strings=[{}]", self.credentials().join(",")),
            "--console".into(),
            "null".into(),
            "--serial".into(),
            "tty".into(),
            "--vsock".into(),
            format!("cid=3,socket={}", self.at(VSOCK)),
            "--api-socket".into(),
            self.at(API),
            "--fs".into(),
            format!("socket={},tag=ro-store", self.at(STORE_SOCKET)),
            format!("socket={},tag=project", self.at(PROJECT_SOCKET)),
        ];
        if !guest.volumes.is_empty() {
            a.push("--disk".into());
            // Raw, said: cloud-hypervisor writes no first sector of a disk whose kind is not (its superblock, here).
            a.extend(guest.volumes.iter().map(|v| format!("path={},image_type=raw", self.at(&v.image))));
        }
        a
    }

    /// Checked before anything is started: the folder and the state folder each a whole path in its plain form,
    /// and something to run on.
    pub fn check(&self) -> Result<()> {
        if !torq_wire::projects::folder_ok(&self.folder) {
            bail!("{:?}: not a folder's whole path in its plain form", self.folder);
        }
        if !torq_wire::projects::folder_ok(&self.share) {
            bail!("{:?}: not a whole path in its plain form", self.share);
        }
        if !torq_wire::projects::folder_ok(&self.store) {
            bail!("{:?}: not a whole path in its plain form", self.store);
        }
        if !self.state.to_str().is_some_and(torq_wire::projects::folder_ok) {
            bail!("{}: not a whole path in its plain form", self.state.display());
        }
        if self.memory_mib < 256 || self.cpus == 0 {
            bail!("{} MiB and {} processors: too little to start", self.memory_mib, self.cpus);
        }
        Ok(())
    }
}

/// Whether `path` is a socket.
pub fn is_socket(path: &Path) -> bool {
    use std::os::unix::fs::FileTypeExt;
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_socket())
}

/// Standard base64, with padding (RFC 4648), as systemd reads a binary credential.
pub fn base64(bytes: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= c.len() {
                out.push(char::from(A[(n >> (18 - 6 * i) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guest() -> Guest {
        Guest::parse(r#"{"kernel":"/nix/store/k/vmlinux","initrd":"/nix/store/i/initrd","cmdline":"console=ttyS0 init=/nix/store/t/init","volumes":[{"image":"store.img","label":"torq-store","size":65536},{"image":"var.img","label":"torq-var","size":65536}],"toplevel":"/nix/store/t"}"#).unwrap()
    }
    fn start() -> Start {
        Start { folder: "/home/alice/My Projects/web".into(), share: "/run/torq-project-vm/folder".into(), store: "/nix/store".into(), state: "/var/lib/torq-project-alice/web".into(), memory_mib: 6144, proxy: None, ssh_key: Some("ssh-ed25519 AAAA torq".into()), cpus: 4 }
    }

    #[test]
    fn base64_as_rfc_4648_says() {
        for (plain, coded) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE="), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64(plain.as_bytes()), coded, "{plain}");
        }
        assert_eq!(base64("/home/alice/My Projects/web".as_bytes()), "L2hvbWUvYWxpY2UvTXkgUHJvamVjdHMvd2Vi");
    }

    #[test]
    fn the_guest_as_its_description_says() {
        let g = guest();
        assert_eq!(g.volumes, [Volume { image: "store.img".into(), label: "torq-store".into(), size_mib: 65536 }, Volume { image: "var.img".into(), label: "torq-var".into(), size_mib: 65536 }]);
        for bad in [r#"{"kernel":"k","initrd":"i","cmdline":"c","volumes":[{"image":"../x","label":"l","size":1}]}"#, r#"{"kernel":"k","initrd":"i","cmdline":"c"}"#, r#"{"initrd":"i","cmdline":"c","volumes":[]}"#, "x"] {
            assert!(Guest::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_programs_arguments() {
        let s = start();
        let [store, project] = s.virtiofsd();
        assert_eq!(store, ["--socket-path=/var/lib/torq-project-alice/web/store.sock", "--shared-dir=/nix/store", "--sandbox=namespace", "--cache=auto", "--readonly"]);
        assert_eq!(project, ["--socket-path=/var/lib/torq-project-alice/web/project.sock", "--shared-dir=/run/torq-project-vm/folder", "--sandbox=namespace", "--cache=auto"]);
        let ch = s.cloud_hypervisor(&guest()).join(" ");
        for part in [
            "--cpus boot=4",
            "--kernel /nix/store/k/vmlinux --initramfs /nix/store/i/initrd --cmdline console=ttyS0 init=/nix/store/t/init",
            "--memory shared=on,size=6144M",
            "--platform oem_strings=[io.systemd.credential.binary:torq.folder=L2hvbWUvYWxpY2UvTXkgUHJvamVjdHMvd2Vi,io.systemd.credential.binary:torq.ssh=c3NoLWVkMjU1MTkgQUFBQSB0b3Jx]",
            "--vsock cid=3,socket=/var/lib/torq-project-alice/web/vsock.sock",
            "--fs socket=/var/lib/torq-project-alice/web/store.sock,tag=ro-store socket=/var/lib/torq-project-alice/web/project.sock,tag=project",
            "--disk path=/var/lib/torq-project-alice/web/store.img,image_type=raw path=/var/lib/torq-project-alice/web/var.img,image_type=raw",
        ] {
            assert!(ch.contains(part), "{part}: {ch}");
        }
    }

    #[test]
    fn a_start_is_checked_first() {
        assert!(start().check().is_ok());
        for bad in [Start { folder: "code/web".into(), ..start() }, Start { folder: "/home/alice/../bob".into(), ..start() }, Start { state: "projects/web".into(), ..start() }, Start { memory_mib: 0, ..start() }, Start { cpus: 0, ..start() }] {
            assert!(bad.check().is_err(), "{bad:?}");
        }
    }
}
