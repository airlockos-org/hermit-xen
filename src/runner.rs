use crate::{ManagedChild, protocol::Channel};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    os::unix::process::ExitStatusExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

pub struct Options {
    guest: String,
    /// Explicitly built outer lab, including its own immutable input closure.
    lab: Option<PathBuf>,
    /// One declared upstream interface for an external application.
    vif: Option<String>,
    repeat: u8,
    cycles: u8,
    ipc_case: String,
    /// Distinct hostile-network scenario; no Cartesian feature permutations.
    net_case: String,
    kernel: Option<PathBuf>,
    peer: Option<PathBuf>,
    peer_expect: String,
    initrd: Option<String>,
    cmdline: String,
    expect: String,
    timeout: u64,
    no_build: bool,
    /// Optional disposable raw VBD size; each warm cycle starts with a fresh disk.
    disk_mib: Option<u32>,
    /// Explicit guest allocation, independently of the outer Xen/dom0 allocation.
    memory_mib: u32,
    /// Whether the test backend must reject writes.
    disk_read_only: bool,
}
impl Options {
    pub fn parse(args: Vec<String>) -> Result<Self> {
        let guest = args
            .windows(2)
            .find(|a| a[0] == "--guest")
            .map(|a| a[1].as_str())
            .unwrap_or("linux");
        ensure!(
            matches!(
                guest,
                "linux"
                    | "hermit"
                    | "ipc"
                    | "service"
                    | "block"
                    | "netfront"
                    | "netback"
                    | "external"
            ),
            "--guest must be linux, hermit, ipc, service, block, netfront, netback or external"
        );
        let hermit = guest != "linux";
        let mut result = Self {
            guest: guest.into(),
            lab: None,
            vif: None,
            repeat: 1,
            cycles: 1,
            ipc_case: "normal".into(),
            net_case: "normal".into(),
            kernel: None,
            peer: None,
            peer_expect: if guest == "netback" {
                "NET_CONTROL_PASS"
            } else {
                "IPC_PEER_PASS"
            }
            .into(),
            initrd: hermit.then(|| "none".into()),
            cmdline: if hermit {
                ""
            } else {
                "console=hvc0 earlyprintk=xen panic=-1 rdinit=/init"
            }
            .into(),
            expect: if matches!(guest, "service" | "netback") {
                "SERVICE_PASS"
            } else if guest == "netfront" {
                "HERMIT_NETFRONT_PASS"
            } else if guest == "block" {
                "HERMIT_BLOCK_PASS"
            } else if guest == "ipc" {
                "HERMIT_IPC_PASS"
            } else if hermit {
                "HERMIT_SMOKE_PASS"
            } else {
                "PVH_SMOKE_PASS"
            }
            .into(),
            timeout: 180,
            no_build: false,
            disk_mib: None,
            memory_mib: 256,
            disk_read_only: false,
        };
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            if arg == "--no-build" {
                result.no_build = true;
                continue;
            }
            let value = args
                .next()
                .with_context(|| format!("missing value for {arg}"))?;
            match arg.as_str() {
                "--guest" => ensure!(value == result.guest, "conflicting --guest options"),
                "--repeat" => result.repeat = value.parse()?,
                "--cycles" => result.cycles = value.parse()?,
                "--ipc-case" => result.ipc_case = value,
                "--net-case" => result.net_case = value,
                "--kernel" => result.kernel = Some(PathBuf::from(value)),
                "--lab" => result.lab = Some(PathBuf::from(value)),
                "--vif" => result.vif = Some(value),
                "--peer" => result.peer = Some(PathBuf::from(value)),
                "--peer-expect" => result.peer_expect = value,
                "--initrd" => result.initrd = Some(value),
                "--cmdline" => result.cmdline = value,
                "--expect" => result.expect = value,
                "--timeout" => result.timeout = value.parse()?,
                "--disk-mib" => result.disk_mib = Some(value.parse()?),
                "--memory-mib" => result.memory_mib = value.parse()?,
                "--disk-access" => {
                    ensure!(
                        matches!(value.as_str(), "ro" | "rw"),
                        "disk access must be ro or rw"
                    );
                    result.disk_read_only = value == "ro";
                }
                _ => bail!("unknown test option {arg}"),
            }
        }
        ensure!(
            (1..=100).contains(&result.repeat),
            "--repeat must be 1..100"
        );
        ensure!(
            (1..=100).contains(&result.cycles),
            "--cycles must be 1..100"
        );
        ensure!(
            matches!(
                result.ipc_case.as_str(),
                "normal" | "malformed" | "peer-failure"
            ),
            "invalid IPC case"
        );
        ensure!(
            matches!(result.guest.as_str(), "service" | "netback" | "external")
                || result.peer.is_none(),
            "--peer requires --guest service, netback or external"
        );
        ensure!(
            result.guest != "service" || (result.kernel.is_some() && result.peer.is_some()),
            "service requires --kernel and --peer"
        );
        ensure!(
            !result.peer_expect.is_empty(),
            "--peer-expect must be nonempty"
        );
        ensure!(
            matches!(
                result.net_case.as_str(),
                "normal" | "retain-grant" | "counter-overrun"
            ),
            "invalid network case"
        );
        ensure!(
            result.net_case != "retain-grant" || result.guest == "netfront",
            "retained-grant case requires netfront"
        );
        ensure!(
            result.net_case != "counter-overrun" || result.guest == "netback",
            "counter-overrun case requires netback"
        );
        if result.guest == "netfront"
            && result.net_case == "retain-grant"
            && result.cmdline.is_empty()
        {
            result.cmdline = " -- --retain-grant".into();
        }
        if matches!(result.guest.as_str(), "ipc" | "service") && result.cmdline.is_empty() {
            result.cmdline = format!(" -- {}", result.ipc_case);
        }
        ensure!(
            result.vif.is_none()
                || (result.guest == "external"
                    && result.vif.as_ref().is_some_and(|v| v.len() <= 512)),
            "--vif is limited to one bounded external application interface"
        );
        if result.guest == "external" {
            ensure!(
                result.kernel.is_some()
                    && result.peer.is_some()
                    && result.lab.is_some()
                    && result.no_build,
                "external mode requires --kernel, --peer, --lab and --no-build"
            );
        }
        ensure!(!result.expect.is_empty(), "--expect must be nonempty");
        ensure!(
            (5..=1800).contains(&result.timeout),
            "timeout must be 5..1800 seconds"
        );
        ensure!(
            !result.cmdline.contains(['\n', '\r']),
            "cmdline cannot contain newlines"
        );
        ensure!(
            result.disk_mib.is_none_or(|size| (1..=256).contains(&size)),
            "disk size must be 1..256 MiB"
        );
        ensure!(
            (4..=1024).contains(&result.memory_mib),
            "memory must be 4..1024 MiB"
        );
        ensure!(
            !result.disk_read_only || result.disk_mib.is_some(),
            "read-only access requires a disk"
        );
        if result.guest == "block" && result.cmdline.is_empty() {
            if result.disk_mib.is_none() {
                result.cmdline = " -- --no-device".into();
            } else if result.disk_read_only {
                result.cmdline = " -- --read-only".into();
            }
        }
        Ok(result)
    }
}

pub fn run(options: Options) -> Result<()> {
    for attempt in 1..=options.repeat {
        println!("Test run {attempt}/{}", options.repeat);
        run_once(&options)?;
    }
    Ok(())
}

fn run_once(options: &Options) -> Result<()> {
    reset()?; // reap only a verified orphan from a previous interrupted controller
    let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%S%.3fZ").to_string();
    let run = std::env::current_dir()?.join(format!(".lab/runs/{stamp}-{}", std::process::id()));
    fs::create_dir_all(&run)?;
    fs::write(".lab/latest", run.to_string_lossy().as_bytes())?;
    let start = Instant::now();
    let mut summary = json!({"schema_version":1,"started_at":chrono::Utc::now().to_rfc3339(),"status":"running", "stage":"preflight", "run_dir":run, "assertions":[]});
    save(&run, &summary)?;
    println!("Run artifacts: {}", run.display());
    let outcome = execute(options, &run, &mut summary);
    if options.guest != "linux" {
        hermit_diagnostics(&run, &mut summary, outcome.is_ok());
    }
    let serial = fs::read(run.join("serial.log")).unwrap_or_default();
    let serial = String::from_utf8_lossy(&serial);
    summary["boot_progress"] = json!({
        "xen_banner":serial.contains("(XEN) Xen version"),
        "hardware_virtualization":serial.contains("SVM enabled") || serial.contains("VMX enabled"),
        "dom0_linux":serial.contains("Linux version"),
        "dom0_rpc_ready":serial.contains("LAB_RPC_READY")
    });
    summary["status"] = json!(if outcome.is_ok() { "passed" } else { "failed" });
    summary["elapsed_seconds"] = json!(start.elapsed().as_secs_f64());
    summary["finished_at"] = json!(chrono::Utc::now().to_rfc3339());
    if let Err(ref e) = outcome {
        summary["error"] = json!(format!("{e:#}"));
    }
    save(&run, &summary)?;
    println!("{}", serde_json::to_string_pretty(&summary)?);
    outcome
}

fn save(run: &Path, summary: &Value) -> Result<()> {
    fs::write(
        run.join("summary.json.tmp"),
        serde_json::to_vec_pretty(summary)?,
    )?;
    fs::rename(run.join("summary.json.tmp"), run.join("summary.json"))?;
    Ok(())
}
fn stage(run: &Path, summary: &mut Value, name: &str) -> Result<()> {
    summary["stage"] = json!(name);
    println!("[{name}]");
    save(run, summary)
}
fn assertion(summary: &mut Value, name: &str, passed: bool) -> Result<()> {
    summary["assertions"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":name,"passed":passed}));
    ensure!(passed, "assertion failed: {name}");
    Ok(())
}
fn record(run: &Path, name: &str, value: &Value) -> Result<()> {
    fs::write(
        run.join(format!("{name}.json")),
        serde_json::to_vec_pretty(value)?,
    )?;
    if let Some(out) = value["stdout"].as_str() {
        fs::write(run.join(format!("{name}.txt")), out)?;
    }
    Ok(())
}

fn execute(options: &Options, run: &Path, summary: &mut Value) -> Result<()> {
    crate::doctor()?;
    fs::copy(".lab/doctor.json", run.join("doctor.json"))?;
    if !options.no_build {
        stage(run, summary, "build")?;
        crate::build_to(&run.join("build.log"))?;
        if options.guest != "linux" && options.kernel.is_none() {
            crate::build_package_to(
                if options.guest == "ipc" {
                    "hermit-ipc"
                } else if options.guest == "netback" {
                    "hermit-netback"
                } else if options.guest == "netfront" {
                    "hermit-netfront"
                } else if options.guest == "block" {
                    "hermit-block"
                } else {
                    "hermit-smoke"
                },
                &run.join("hermit-build.log"),
            )?;
        }
    }
    if options.guest == "ipc" && !options.no_build {
        crate::build_package_to("ipc-peer", &run.join("peer-build.log"))?;
    }
    if options.guest == "netfront" && !options.no_build {
        crate::build_package_to("net-peer", &run.join("peer-build.log"))?;
    }
    if options.guest == "netback" && !options.no_build {
        crate::build_package_to("net-control", &run.join("peer-build.log"))?;
        crate::build_package_to("hermit-net-hostile", &run.join("hostile-build.log"))?;
    }
    let lab = fs::canonicalize(
        options
            .lab
            .as_deref()
            .unwrap_or(Path::new(".lab/build/lab")),
    )
    .context("build the selected lab first")?;
    fs::copy("flake.lock", run.join("flake.lock"))?;
    fs::write(run.join("lab-path.txt"), lab.to_string_lossy().as_bytes())?;
    let inputs = run.join("inputs");
    fs::create_dir(&inputs)?;
    let _inputs_cleanup = Disposable(inputs.clone());
    let kernel = options.kernel.clone().unwrap_or_else(|| {
        if options.guest == "ipc" {
            PathBuf::from(".lab/build/hermit-ipc/kernel.elf")
        } else if options.guest == "netback" {
            PathBuf::from(".lab/build/hermit-netback/kernel.elf")
        } else if options.guest == "netfront" {
            PathBuf::from(".lab/build/hermit-netfront/kernel.elf")
        } else if options.guest == "block" {
            PathBuf::from(".lab/build/hermit-block/kernel.elf")
        } else if options.guest == "hermit" {
            PathBuf::from(".lab/build/hermit-smoke/kernel.elf")
        } else {
            lab.join("guest-kernel")
        }
    });
    fs::copy(&kernel, inputs.join("kernel"))
        .context("guest kernel: build it first or supply --kernel")?;
    if matches!(
        options.guest.as_str(),
        "ipc" | "service" | "netback" | "external"
    ) {
        let peer = options
            .peer
            .as_deref()
            .unwrap_or(if options.guest == "netback" {
                Path::new(".lab/build/net-control/bin/xen-net-control")
            } else {
                Path::new(".lab/build/ipc-peer/bin/xen-ipc-peer")
            });
        fs::copy(peer, inputs.join("ipc-peer"))?;
        fs::copy(peer, run.join("ipc-peer"))?;
        diagnostic_command(run, "peer-sha256", "sha256sum", &["ipc-peer"]);
    }
    if options.guest == "netback" {
        fs::copy(lab.join("guest-kernel"), inputs.join("net-linux-kernel"))?;
        fs::copy(
            lab.join("network-guest-initrd"),
            inputs.join("net-linux-initrd"),
        )?;
        fs::copy(
            ".lab/build/hermit-net-hostile/kernel.elf",
            inputs.join("net-hostile-kernel"),
        )?;
        fs::copy(
            ".lab/build/hermit-net-hostile/provenance.json",
            run.join("hostile-provenance.json"),
        )?;
    }
    if options.guest == "netfront" {
        let peer = Path::new(".lab/build/net-peer/bin/xen-net-peer");
        fs::copy(peer, inputs.join("net-peer"))?;
        fs::copy(peer, run.join("net-peer"))?;
        diagnostic_command(run, "peer-sha256", "sha256sum", &["net-peer"]);
    }
    if options.guest != "linux" {
        fs::copy(&kernel, run.join("kernel.elf"))?;
        fs::write(
            run.join("kernel-source.txt"),
            fs::canonicalize(&kernel)?.to_string_lossy().as_bytes(),
        )?;
        if options.kernel.is_none() {
            fs::copy(
                if options.guest == "ipc" {
                    ".lab/build/hermit-ipc/provenance.json"
                } else if options.guest == "netback" {
                    ".lab/build/hermit-netback/provenance.json"
                } else if options.guest == "netfront" {
                    ".lab/build/hermit-netfront/provenance.json"
                } else if options.guest == "block" {
                    ".lab/build/hermit-block/provenance.json"
                } else {
                    ".lab/build/hermit-smoke/provenance.json"
                },
                run.join("hermit-provenance.json"),
            )?;
        }
        diagnostic_command(run, "elf", "readelf", &["-h", "-l", "-n", "kernel.elf"]);
        diagnostic_command(run, "kernel-sha256", "sha256sum", &["kernel.elf"]);
    }
    let has_initrd = options.initrd.as_deref() != Some("none");
    if has_initrd {
        fs::copy(
            options
                .initrd
                .as_deref()
                .map(Path::new)
                .unwrap_or(&lab.join("guest-initrd")),
            inputs.join("initrd"),
        )?;
    }
    let disk = options.disk_mib.map_or_else(String::new, |_| {
        let access = if options.disk_read_only { "ro" } else { "rw" };
        format!("disk = ['format=raw, vdev=xvda, access={access}, backendtype=phy, target=/run/xen-lab-block.img']\n")
    });
    let network = if let Some(vif) = &options.vif {
        format!("vif = [{}]\n", serde_json::to_string(vif)?)
    } else if options.guest == "netfront" {
        "vif = ['mac=02:16:3e:00:00:42,script=/etc/xen/scripts/true']\n".to_owned()
    } else {
        String::new()
    };
    let cfg = format!(
        r#"name = 'pvh-smoke'
type = 'pvh'
memory = {memory}
vcpus = 1
kernel = '/inputs/kernel'
{initrd}extra = {cmdline}
on_poweroff = 'preserve'
on_reboot = 'preserve'
on_crash = 'preserve'
{disk}{network}"#,
        memory = options.memory_mib,
        initrd = if has_initrd {
            "ramdisk = '/inputs/initrd'\n"
        } else {
            ""
        },
        cmdline = serde_json::to_string(&options.cmdline)?,
    );
    fs::write(inputs.join("guest.cfg"), cfg)?;
    fs::copy(inputs.join("guest.cfg"), run.join("guest.cfg"))?;
    fs::copy(lab.join("versions.json"), run.join("versions.json"))?;
    summary["guest_elf_bytes"] = json!(fs::metadata(&kernel)?.len());
    summary["guest"] = json!({"kind":options.guest,"kernel":kernel,"initrd":options.initrd,"cmdline":options.cmdline,"expected_marker":options.expect,"timeout_seconds":options.timeout,"disk_mib":options.disk_mib,"disk_read_only":options.disk_read_only,"memory_mib":options.memory_mib});
    let sockets = std::env::temp_dir().join(format!(
        "hx-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_millis()
    ));
    fs::create_dir(&sockets)?;
    let _socket_cleanup = Disposable(sockets.clone());
    let qmp_sock = sockets.join("qmp");
    let rpc_sock = sockets.join("rpc");
    let output = run.join("dom0");
    fs::create_dir(&output)?;
    let args = vec![
        "-name".into(),
        "hermit-xen-lab".into(),
        "-machine".into(),
        "q35,accel=kvm".into(),
        "-cpu".into(),
        "host".into(),
        "-smp".into(),
        "4".into(),
        "-m".into(),
        "6144".into(),
        "-display".into(),
        "none".into(),
        "-no-reboot".into(),
        "-nic".into(),
        "none".into(),
        "-cdrom".into(),
        lab.join("boot.iso").display().to_string(),
        "-boot".into(),
        "d".into(),
        "-serial".into(),
        format!("file:{}", run.join("serial.log").display()),
        "-qmp".into(),
        format!("unix:{},server=on,wait=off", qmp_sock.display()),
        "-chardev".into(),
        format!(
            "socket,id=control,path={},server=on,wait=off",
            rpc_sock.display()
        ),
        "-device".into(),
        "virtio-serial-pci".into(),
        "-device".into(),
        "virtserialport,chardev=control,name=lab.control".into(),
        "-virtfs".into(),
        format!(
            "local,path={},mount_tag=inputs,security_model=none,readonly=on",
            inputs.display()
        ),
        "-virtfs".into(),
        format!(
            "local,path={},mount_tag=artifacts,security_model=none",
            output.display()
        ),
    ];
    record(
        run,
        "qemu-command",
        &json!({"program":lab.join("qemu"),"args":args}),
    )?;
    stage(run, summary, "qemu-start")?;
    let mut child = ManagedChild::spawn(
        Command::new(lab.join("qemu"))
            .args(&args)
            .stdin(Stdio::null())
            .stdout(fs::File::create(run.join("qemu.stdout.log"))?)
            .stderr(fs::File::create(run.join("qemu.stderr.log"))?),
    )?;
    let active = json!({"pid":child.0.id(),"start_time":process_start(child.0.id())?,"sockets":sockets,"run":run});
    fs::write(".lab/active.json", serde_json::to_vec_pretty(&active)?)?;
    let result = test_vm(options, run, summary, &mut child, &qmp_sock, &rpc_sock);
    // Always capture the real QEMU status, including early exits and forced termination.
    let already_exited = child.0.try_wait()?.is_some();
    let status = child.stop()?;
    summary["qemu_exit"] = json!({"code":status.code(),"signal":status.signal()});
    let _ = fs::remove_file(".lab/active.json");
    if already_exited && !status.success() && result.is_err() {
        return result.context(format!("QEMU exited unexpectedly: {status}"));
    }
    if result.is_ok() {
        ensure!(
            status.success(),
            "QEMU failed to shut down normally: {status}"
        );
        stage(run, summary, "complete")?;
    }
    result
}

struct Disposable(PathBuf);
impl Drop for Disposable {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn test_vm(
    options: &Options,
    run: &Path,
    summary: &mut Value,
    child: &mut ManagedChild,
    qmp_sock: &Path,
    rpc_sock: &Path,
) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(180);
    while !qmp_sock.exists() {
        check_alive(child)?;
        ensure!(Instant::now() < deadline, "QEMU startup timed out");
        thread::sleep(Duration::from_millis(100));
    }
    let mut qmp = Channel::connect(qmp_sock, &run.join("qmp.jsonl"), true)?;
    record(run, "qmp-greeting", &qmp.greeting()?)?;
    qmp.qmp("qmp_capabilities")?;
    let kvm = qmp.qmp("query-kvm")?;
    record(run, "kvm", &kvm)?;
    assertion(
        summary,
        "QEMU KVM enabled",
        kvm["return"]["enabled"] == true,
    )?;
    stage(run, summary, "dom0-boot")?;
    loop {
        check_alive(child)?;
        let serial = fs::read(run.join("serial.log")).unwrap_or_default();
        let serial = String::from_utf8_lossy(&serial);
        ensure!(
            !serial.contains("Kernel panic - not syncing") && !serial.contains("Panic on CPU"),
            "boot crash detected; inspect serial.log"
        );
        if serial.contains("LAB_RPC_READY") {
            break;
        }
        ensure!(
            Instant::now() < deadline,
            "dom0 boot timed out; inspect serial.log"
        );
        thread::sleep(Duration::from_millis(200));
    }
    let mut rpc = Channel::connect(rpc_sock, &run.join("rpc.jsonl"), false)?;
    // Once RPC works, gather diagnostics after every test outcome.
    let outcome = (|| {
        summary["cycles"] = json!([]);
        for cycle in 1..=options.cycles {
            if cycle > 1 {
                rpc.checked(
                    &[
                        "truncate",
                        "-s",
                        "0",
                        "/lab/xen-console/guest-pvh-smoke.log",
                    ],
                    5,
                )?;
                let _ = rpc.exec(&["systemctl", "reset-failed", "lab-ipc-peer.service"], 5);
                rpc.checked(&["rm", "-f", "/lab/peer.log"], 5)?;
            }
            let cycle_run = run.join(format!("cycle-{cycle}"));
            fs::create_dir(&cycle_run)?;
            let started = Instant::now();
            let result = smoke(options, &cycle_run, summary, &mut rpc, child);
            summary["cycles"].as_array_mut().unwrap().push(json!({"cycle":cycle,"passed":result.is_ok(),"seconds":started.elapsed().as_secs_f64()}));
            // Keep the latest console at the established diagnostic path too.
            let _ = fs::copy(
                cycle_run.join("guest-console.txt"),
                run.join("guest-console.txt"),
            );
            if result.is_err() {
                let _ = rpc.exec(&["xl", "pause", "pvh-smoke"], 5);
                let _ = snapshot(&cycle_run, &mut rpc);
                for name in ["guest-registers.txt", "guest-registers.json"] {
                    let _ = fs::copy(cycle_run.join(name), run.join(name));
                }
            }
            let mut cycle_summary = summary.clone();
            cycle_summary["run_dir"] = json!(cycle_run);
            cycle_summary["status"] = json!(if result.is_ok() { "passed" } else { "failed" });
            cycle_summary["elapsed_seconds"] = json!(started.elapsed().as_secs_f64());
            if let Err(ref error) = result {
                cycle_summary["error"] = json!(format!("{error:#}"));
            }
            save(&cycle_run, &cycle_summary)?;
            result?;
        }
        Ok(())
    })();
    if matches!(options.guest.as_str(), "ipc" | "service" | "netback") {
        let _ = rpc.exec(&["systemctl", "stop", "lab-ipc-peer.service"], 5);
    }
    if options.guest == "netfront" {
        let _ = rpc.exec(&["systemctl", "stop", "lab-net-peer.service"], 5);
    }
    if outcome.is_err() {
        let _ = rpc.exec(&["xl", "pause", "pvh-smoke"], 5);
    }
    let _ = snapshot(run, &mut rpc);
    let _ = qmp
        .qmp("query-status")
        .and_then(|r| record(run, "qmp-final-status", &r));
    // Ask dom0 to power off Xen; then bounded QMP quit if shutdown is unsuccessful.
    let _ = rpc.exec(&["xl", "destroy", "pvh-smoke"], 5);
    if options.guest == "netback" {
        netback_cleanup(&mut rpc);
    }
    let _ = rpc.exec(&["systemctl", "poweroff", "--no-block"], 5);
    let shutdown_deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < shutdown_deadline && child.0.try_wait()?.is_none() {
        if crate::check_cancel().is_err() {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    if child.0.try_wait()?.is_none() {
        let _ = qmp.qmp("quit");
        let quit_deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < quit_deadline && child.0.try_wait()?.is_none() {
            thread::sleep(Duration::from_millis(50));
        }
    }
    outcome
}
fn check_alive(child: &mut ManagedChild) -> Result<()> {
    crate::check_cancel()?;
    if let Some(status) = child.0.try_wait()? {
        bail!("QEMU exited unexpectedly: {status}");
    }
    Ok(())
}

fn smoke(
    options: &Options,
    run: &Path,
    summary: &mut Value,
    rpc: &mut Channel,
    child: &mut ManagedChild,
) -> Result<()> {
    stage(run, summary, "xen-baseline")?;
    let info = rpc.checked(&["xl", "info"], 10)?;
    record(run, "xl-info", &info)?;
    let text = info["stdout"].as_str().unwrap_or_default();
    assertion(
        summary,
        "real Xen with PVH capability",
        text.contains("xen_major") && text.contains("hvm"),
    )?;
    let domains = rpc.checked(&["xl", "list"], 10)?;
    record(run, "xl-list-before", &domains)?;
    assertion(
        summary,
        "dom0 operational",
        domains["stdout"]
            .as_str()
            .unwrap_or_default()
            .contains("Domain-0"),
    )?;
    stage(run, summary, "pvh-create")?;
    if options.guest == "netfront" {
        rpc.checked(&["modprobe", "xen-netback"], 10)?;
    }
    if let Some(size) = options.disk_mib {
        rpc.checked(&["modprobe", "xen-blkback"], 10)?;
        rpc.checked(&["modprobe", "loop"], 10)?;
        rpc.checked(&["rm", "-f", "/run/xen-lab-block.img"], 10)?;
        rpc.checked(
            &[
                "truncate",
                "-s",
                &format!("{size}M"),
                "/run/xen-lab-block.img",
            ],
            10,
        )?;
    }
    // Start paused so the declared PVH mode can be checked before execution.
    let create = rpc.exec(&["xl", "-vvv", "create", "-p", "/inputs/guest.cfg"], 30)?;
    record(run, "xl-create", &create)?;
    ensure!(create["code"] == 0, "PVH create failed: {create}");
    let config = rpc.checked(&["xl", "list", "-l", "pvh-smoke"], 5)?;
    record(run, "xl-list-paused", &config)?;
    let config: Value =
        serde_json::from_str(config["stdout"].as_str().context("missing domain config")?)?;
    assertion(
        summary,
        "domU type is PVH",
        config[0]["config"]["c_info"]["type"] == "pvh",
    )?;
    let memory = config[0]["config"]["b_info"]["target_memkb"]
        .as_u64()
        .context("Xen omitted guest memory target")?;
    summary["reported_guest_memory_kib"] = json!(memory);
    assertion(
        summary,
        "Xen guest memory matches requested allocation",
        memory == u64::from(options.memory_mib) * 1024,
    )?;
    if options.guest == "netfront" {
        netfront_start(options, run, rpc, child)?;
    }
    if options.guest == "external" {
        // The consuming project's controller owns setup and assertions. Start it
        // while the supplied ELF remains paused, so real services can be ready
        // before a production application's bounded startup deadline begins.
        stage(run, summary, "external-controller")?;
        let domid = rpc.checked(&["xl", "domid", "pvh-smoke"], 5)?;
        let domid = domid["stdout"]
            .as_str()
            .context("missing domain ID")?
            .trim();
        let result = rpc.exec(&["/inputs/ipc-peer", domid], options.timeout.min(120))?;
        record(run, "external-controller", &result)?;
        assertion(
            summary,
            "external controller succeeded",
            result["code"] == 0,
        )?;
        assertion(
            summary,
            "external acceptance marker",
            result["stdout"]
                .as_str()
                .unwrap_or_default()
                .contains(&options.peer_expect),
        )?;
        let console = rpc.checked(&["cat", "/lab/xen-console/guest-pvh-smoke.log"], 5)?;
        record(run, "external-guest-console", &console)?;
        let text = console["stdout"].as_str().unwrap_or_default();
        assertion(
            summary,
            "production application marker",
            text.contains(&options.expect),
        )?;
        assertion(summary, "no guest panic", !text.contains("panicked at"))?;
        return Ok(());
    }
    rpc.checked(&["xl", "unpause", "pvh-smoke"], 5)?;
    if matches!(options.guest.as_str(), "ipc" | "service" | "netback") {
        ipc_start(options, run, summary, rpc, child)?;
    }
    if options.guest == "netback" {
        netback_scenario(options, run, summary, rpc, child)?;
    }
    stage(run, summary, "pvh-smoke")?;
    let deadline = Instant::now() + Duration::from_secs(options.timeout);
    let mut events = fs::File::create(run.join("lifecycle.jsonl"))?;
    loop {
        check_alive(child)?;
        let list = rpc.checked(&["xl", "list", "-v", "pvh-smoke"], 5)?;
        let text = list["stdout"].as_str().unwrap_or_default();
        let fields: Vec<_> = text
            .lines()
            .find(|l| l.starts_with("pvh-smoke "))
            .context("PVH domain disappeared unexpectedly")?
            .split_whitespace()
            .collect();
        ensure!(fields.len() >= 8, "invalid xl list -v row: {text}");
        let state = fields[4];
        writeln!(
            events,
            "{}",
            json!({"at":chrono::Utc::now().to_rfc3339(),"state":state,"reason":fields[7],"xl_list":text})
        )?;
        if state.as_bytes().get(3) == Some(&b's') {
            record(run, "xl-list-shutdown", &list)?;
            summary["guest_shutdown_reason"] = json!(fields[7]);
            assertion(
                summary,
                "guest shutdown reason is poweroff",
                fields[7] == "0",
            )?;
            break;
        }
        ensure!(
            Instant::now() < deadline,
            "PVH guest timed out; inspect dom0/xen-console/guest-pvh-smoke.log and xl-dmesg.txt"
        );
        thread::sleep(Duration::from_millis(200));
    }
    // Shutdown can precede xenconsoled draining the last ring bytes.
    // Read via dom0 as well, avoiding host/9p metadata visibility races.
    let drain_deadline = Instant::now() + Duration::from_secs(5);
    let console = loop {
        let response = rpc.exec(&["cat", "/lab/xen-console/guest-pvh-smoke.log"], 5)?;
        let text = response["stdout"].as_str().unwrap_or_default().to_owned();
        let drained = text.lines().any(|l| l.trim() == options.expect)
            && (options.guest != "hermit"
                || HERMIT_MARKERS
                    .iter()
                    .all(|marker| text.lines().any(|line| line.trim() == *marker)));
        if drained || Instant::now() >= drain_deadline {
            record(run, "guest-console", &response)?;
            break text;
        }
        check_alive(child)?;
        thread::sleep(Duration::from_millis(100));
    };
    rpc.checked(&["sync"], 5)?;
    assertion(
        summary,
        "guest console expected marker",
        console.lines().any(|l| l.trim() == options.expect),
    )?;
    assertion(
        summary,
        "no guest failure marker",
        !console.contains("PVH_SMOKE_FAIL"),
    )?;
    if options.guest == "block" {
        for marker in [
            "XENSTORE_SHARED_PASS",
            "XENSTORE_TRANSACTION_PASS",
            "XENSTORE_WATCH_PASS",
            "HERMIT_XEN_PVH_ENTRY",
            "XEN_PVCLOCK_READY",
            "XEN_EVENTS_READY",
            "HERMIT_XEN_SHUTDOWN",
        ] {
            assertion(summary, marker, console.contains(marker))?;
        }
        if options.disk_mib.is_some() {
            for marker in [
                "XEN_BLOCK_READY",
                "HERMIT_BLOCK_IO_PASS",
                "XEN_BLOCK_RELEASED grants=0",
            ] {
                assertion(summary, marker, console.contains(marker))?;
            }
        } else {
            assertion(
                summary,
                "missing VBD rejected",
                console.contains("HERMIT_BLOCK_NO_DEVICE_PASS"),
            )?;
        }
    }
    if options.guest == "netfront" {
        netfront_finish(options, run, summary, rpc, &console)?;
    }
    if options.guest == "hermit" {
        let mut cursor = 0;
        for marker in HERMIT_MARKERS {
            let found = console[cursor..].lines().any(|line| line.trim() == *marker);
            assertion(summary, marker, found)?;
            cursor += console[cursor..].find(marker).unwrap() + marker.len();
        }
        assertion(summary, "no Hermit panic", !console.contains("panicked at"))?;
    }
    if matches!(options.guest.as_str(), "ipc" | "service" | "netback") {
        ipc_finish(options, run, summary, rpc, &console)?;
    }
    rpc.checked(&["xl", "destroy", "pvh-smoke"], 5)?;
    if options.guest == "netback" {
        netback_cleanup(rpc);
    }
    let list = rpc.checked(&["xl", "list"], 5)?;
    record(run, "xl-list-after", &list)?;
    assertion(
        summary,
        "domU removed cleanly",
        !list["stdout"]
            .as_str()
            .unwrap_or_default()
            .contains("pvh-smoke"),
    )?;
    stage(run, summary, "guest-validated")
}

fn snapshot(run: &Path, rpc: &mut Channel) -> Result<()> {
    if let Ok(id) = rpc.checked(&["xl", "domid", "pvh-smoke"], 5)
        && let Some(id) = id["stdout"].as_str()
        && let Ok(value) = rpc.exec(&["xenctx", id.trim(), "0"], 5)
    {
        record(run, "guest-registers", &value)?;
    }
    let commands: &[(&str, &[&str])] = &[
        (
            "guest-console",
            &["cat", "/lab/xen-console/guest-pvh-smoke.log"],
        ),
        ("peer-console", &["cat", "/lab/peer.log"]),
        (
            "peer-status",
            &[
                "systemctl",
                "show",
                "lab-ipc-peer.service",
                "-p",
                "ExecMainStatus",
                "-p",
                "ExecMainCode",
                "-p",
                "SubState",
            ],
        ),
        ("xl-dmesg", &["xl", "dmesg"]),
        ("xl-list-final", &["xl", "list", "-l"]),
        ("xl-vcpu-list", &["xl", "vcpu-list"]),
        ("xenstore", &["xenstore-ls", "-f"]),
        ("dom0-dmesg", &["dmesg"]),
        (
            "dom0-journal",
            &["journalctl", "-b", "--no-pager", "-o", "short-monotonic"],
        ),
        ("systemd-failed", &["systemctl", "--failed", "--no-pager"]),
    ];
    for (name, argv) in commands {
        match rpc.exec(argv, 10) {
            Ok(value) => record(run, name, &value)?,
            Err(e) => {
                fs::write(run.join(format!("{name}.error")), format!("{e:#}"))?;
                break;
            }
        }
    }
    let _ = rpc.exec(&["cp", "-r", "/var/log/xen", "/lab/xen-logs"], 10);
    let _ = rpc.exec(&["sync"], 5);
    Ok(())
}

fn process_start(pid: u32) -> Result<String> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat"))?;
    Ok(stat
        .rsplit_once(')')
        .context("invalid process stat")?
        .1
        .split_whitespace()
        .nth(19)
        .context("missing start time")?
        .into())
}

pub fn reset() -> Result<()> {
    let path = Path::new(".lab/active.json");
    if !path.exists() {
        return Ok(());
    }
    let active: Value = serde_json::from_slice(&fs::read(path)?)?;
    let pid = active["pid"].as_u64().context("invalid active PID")? as u32;
    if process_start(pid).is_ok_and(|s| active["start_time"] == s) {
        let cmdline = fs::read(format!("/proc/{pid}/cmdline"))?;
        ensure!(
            String::from_utf8_lossy(&cmdline).contains("hermit-xen-lab"),
            "refusing to stop unrecognized PID {pid}"
        );
        unsafe {
            libc::kill(pid as i32, libc::SIGKILL);
        }
    }
    if let Some(sockets) = active["sockets"].as_str() {
        let sockets = Path::new(sockets);
        if sockets.parent() == Some(std::env::temp_dir().as_path())
            && sockets
                .file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("hx-"))
        {
            let _ = fs::remove_dir_all(sockets);
        }
    }
    if let Some(run) = active["run"].as_str() {
        let run = Path::new(run);
        let runs = fs::canonicalize(".lab/runs")?;
        if run.parent() == Some(runs.as_path()) {
            let _ = fs::remove_dir_all(run.join("inputs"));
            if let Ok(data) = fs::read(run.join("summary.json")) {
                let mut summary: Value = serde_json::from_slice(&data)?;
                if summary["status"] == "running" {
                    summary["status"] = json!("interrupted");
                    summary["error"] =
                        json!("controller terminated without completing; reset reaped orphan");
                    summary["finished_at"] = json!(chrono::Utc::now().to_rfc3339());
                    summary["qemu_exit"] = json!({"code":null,"signal":null,"observed":false});
                    save(run, &summary)?;
                }
            }
        }
    }
    fs::remove_file(path)?;
    Ok(())
}

const HERMIT_MARKERS: &[&str] = &[
    "HERMIT_XEN_PVH_ENTRY",
    "HERMIT_XEN_CPU_READY",
    "HERMIT_XEN_MEMORY_READY",
    "HERMIT_KERNEL_READY",
    "HERMIT_APP_ENTER",
    "HERMIT_APP_ALLOC_OK",
    "HERMIT_APP_THREAD_OK",
    "HERMIT_APP_TIMER_OK",
    "HERMIT_APP_CLOCK_OK",
    "HERMIT_SMOKE_PASS",
    "HERMIT_XEN_SHUTDOWN",
];

// Diagnostics never overwrite the test outcome, but tool failures remain visible.
fn diagnostic_command(run: &Path, name: &str, program: &str, args: &[&str]) {
    let result = (|| -> Result<()> {
        let output = fs::File::create(run.join(format!("{name}.txt")))?;
        let mut child = ManagedChild::spawn(
            Command::new(program)
                .args(args)
                .current_dir(run)
                .stdin(Stdio::null())
                .stdout(output.try_clone()?)
                .stderr(output),
        )?;
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(status) = child.0.try_wait()? {
                ensure!(status.success(), "{program}: {status}");
                return Ok(());
            }
            ensure!(Instant::now() < deadline, "{program}: diagnostic timeout");
            thread::sleep(Duration::from_millis(20));
        }
    })();
    if let Err(error) = result {
        let _ = fs::write(run.join(format!("{name}.error")), format!("{error:#}"));
    }
}

fn hermit_diagnostics(run: &Path, summary: &mut Value, passed: bool) {
    let console = fs::read_to_string(run.join("guest-console.txt"))
        .or_else(|_| fs::read_to_string(run.join("dom0/xen-console/guest-pvh-smoke.log")))
        .unwrap_or_default();
    let markers: Vec<_> = HERMIT_MARKERS
        .iter()
        .filter(|m| console.lines().any(|l| l.trim() == **m))
        .copied()
        .collect();
    let stage = if passed {
        "complete"
    } else if console.contains("HERMIT_SMOKE_PASS") || console.contains("HERMIT_IPC_PASS") {
        "shutdown"
    } else if console.contains("HERMIT_IPC_CONNECTED") {
        "ipc-events-timers-or-messaging"
    } else if console.contains("XEN_IPC_OFFER") {
        "ipc-peer-establishment"
    } else if console.contains("HERMIT_KERNEL_READY") {
        "application"
    } else if console.contains("HERMIT_XEN_MEMORY_READY") {
        "kernel-initialization"
    } else if console.contains("HERMIT_XEN_CPU_READY") {
        "memory-setup"
    } else if console.contains("HERMIT_XEN_PVH_ENTRY") {
        "early-cpu-initialization"
    } else if run.join("cycle-1/xl-list-paused.json").exists() {
        "early-entry-before-console"
    } else {
        "loading-or-lab-boot"
    };
    summary["hermit"] = json!({"stage":stage,"observed_markers":markers});
    if let Ok(registers) = fs::read_to_string(run.join("guest-registers.txt"))
        && let Some(rip) = registers
            .lines()
            .find_map(|l| l.strip_prefix("rip: "))
            .and_then(|s| s.split_whitespace().next())
    {
        diagnostic_command(
            run,
            "guest-rip-symbol",
            "addr2line",
            &["-i", "-f", "-C", "-e", "kernel.elf", &format!("0x{rip}")],
        );
    }
}

fn ipc_start(
    options: &Options,
    run: &Path,
    summary: &mut Value,
    rpc: &mut Channel,
    child: &mut ManagedChild,
) -> Result<()> {
    stage(run, summary, "ipc-establishment")?;
    let deadline = Instant::now() + Duration::from_secs(options.timeout.min(15));
    let offer = loop {
        check_alive(child)?;
        let value = rpc.exec(&["cat", "/lab/xen-console/guest-pvh-smoke.log"], 5)?;
        let text = value["stdout"].as_str().unwrap_or_default();
        if let Some(line) = text.lines().find(|l| l.starts_with("XEN_IPC_OFFER ")) {
            break line.to_owned();
        }
        ensure!(
            !text.contains("panicked at"),
            "Hermit panicked before IPC offer: {text}"
        );
        ensure!(
            Instant::now() < deadline,
            "no IPC offer; guest output: {text}"
        );
        thread::sleep(Duration::from_millis(100));
    };
    let field = |name: &str| -> Result<String> {
        let value = offer
            .split_whitespace()
            .find_map(|f| f.strip_prefix(&format!("{name}=")))
            .context("invalid IPC offer")?;
        value.parse::<u64>()?;
        Ok(value.into())
    };
    let port = field("port")?;
    let grant = field("grant")?;
    let session = field("session")?;
    let domid = rpc.checked(&["xl", "domid", "pvh-smoke"], 5)?;
    let domid = domid["stdout"]
        .as_str()
        .context("missing domid")?
        .trim()
        .to_owned();
    let sample = |rpc: &mut Channel| -> Result<(f64, u64, String, Value)> {
        let v = rpc.checked(&["xl", "list", "pvh-smoke"], 5)?;
        let line = v["stdout"]
            .as_str()
            .unwrap_or_default()
            .lines()
            .find(|l| l.starts_with("pvh-smoke "))
            .context("guest missing")?;
        let f: Vec<_> = line.split_whitespace().collect();
        Ok((f[5].parse()?, f[2].parse()?, f[4].into(), v))
    };
    let (before, memory, _, before_raw) = sample(rpc)?;
    record(run, "idle-before", &before_raw)?;
    let start = Instant::now();
    let xentop = rpc.checked(&["xentop", "-b", "-i", "2", "-d", "2"], 6)?;
    record(run, "idle-xentop", &xentop)?;
    let row = xentop["stdout"]
        .as_str()
        .unwrap_or_default()
        .lines()
        .rfind(|l| l.split_whitespace().next() == Some("pvh-smoke"))
        .context("xentop omitted IPC domain")?;
    let fields: Vec<_> = row.split_whitespace().collect();
    let cpu_percent: f64 = fields
        .get(3)
        .context("xentop missing CPU percent")?
        .parse()?;
    let resident_kib: u64 = fields.get(4).context("xentop missing memory")?.parse()?;
    let (after, _, state, after_raw) = sample(rpc)?;
    record(run, "idle-after", &after_raw)?;
    let seconds = start.elapsed().as_secs_f64();
    let upper = (after - before + 0.1).max(0.0) / seconds * 100.0;
    summary["idle"] = json!({"sample_seconds":seconds,"cpu_seconds_delta":after-before,"cpu_percent_upper_bound":upper,"xl_resolution_seconds":0.1,"state":state,"allocated_memory_mib":memory});
    summary["idle"]["xentop_cpu_percent"] = json!(cpu_percent);
    summary["idle"]["resident_kib"] = json!(resident_kib);
    assertion(summary, "xentop idle CPU under 1%", cpu_percent < 1.0)?;
    assertion(
        summary,
        "idle vCPU blocked",
        state.as_bytes().get(1) == Some(&b'b'),
    )?;
    assertion(
        summary,
        "idle CPU below 6% (xl quantization bound)",
        upper < 6.0,
    )?;
    record(
        run,
        "ipc-offer",
        &json!({"domid":domid,"port":port,"grant":grant,"session":session,"authorized_peer":0,"case":options.ipc_case}),
    )?;
    // The service manager owns the peer process, so RPC never leaves an untracked child.
    let response = rpc.checked(
        &[
            "systemd-run",
            "--unit=lab-ipc-peer",
            "--property=Type=exec",
            "--property=RemainAfterExit=yes",
            if options.guest == "netback" {
                "--property=RuntimeMaxSec=180"
            } else {
                "--property=RuntimeMaxSec=30"
            },
            "--property=TimeoutStopSec=2",
            "--property=StandardOutput=append:/lab/peer.log",
            "--property=StandardError=append:/lab/peer.log",
            "/inputs/ipc-peer",
            &domid,
            &port,
            &grant,
            &session,
            &options.ipc_case,
        ],
        5,
    )?;
    record(run, "peer-start", &response)
}
fn ipc_finish(
    options: &Options,
    run: &Path,
    summary: &mut Value,
    rpc: &mut Channel,
    console: &str,
) -> Result<()> {
    if options.guest == "ipc" {
        check_ipc_fixture(options, summary, console)?;
    } else {
        for marker in [
            "HERMIT_XEN_PVH_ENTRY",
            "HERMIT_KERNEL_READY",
            "XEN_PVCLOCK_READY",
            "XEN_EVENTS_READY",
            "XEN_IPC_RELEASED grants=0 maps=0",
            "HERMIT_XEN_SHUTDOWN",
        ] {
            assertion(summary, marker, console.contains(marker))?;
        }
        assertion(summary, "no Hermit panic", !console.contains("panicked at"))?;
    }
    if options.guest == "netback" {
        assertion(
            summary,
            "three Linux frontend lifetimes complete",
            console.contains("HERMIT_NETBACK_PASS packets=1800 quarantined=1"),
        )?;
        assertion(
            summary,
            "stale backend handle rejected",
            console.contains("NETBACK_STALE_HANDLE_REJECTED"),
        )?;
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        let status = rpc.checked(
            &[
                "systemctl",
                "show",
                "lab-ipc-peer.service",
                "-p",
                "ExecMainStatus",
                "-p",
                "ExecMainCode",
                "-p",
                "SubState",
            ],
            5,
        )?;
        if !status["stdout"]
            .as_str()
            .unwrap_or_default()
            .contains("SubState=running")
        {
            break status;
        }
        ensure!(Instant::now() < deadline, "peer did not exit");
        thread::sleep(Duration::from_millis(50));
    };
    record(run, "peer-status", &status)?;
    let text = status["stdout"].as_str().unwrap_or_default();
    let expected = if options.ipc_case == "peer-failure" {
        42
    } else {
        0
    };
    assertion(
        summary,
        "peer expected exit status",
        text.lines()
            .any(|l| l == format!("ExecMainStatus={expected}"))
            && text.contains("ExecMainCode=1"),
    )?;
    let log = rpc.checked(&["cat", "/lab/peer.log"], 5)?;
    record(run, "peer-console", &log)?;
    let log = log["stdout"].as_str().unwrap_or_default();
    if expected == 0 {
        assertion(
            summary,
            &options.peer_expect,
            log.lines().any(|l| l == options.peer_expect),
        )?;
    }
    summary["peer_events"] = json!(
        log.lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .collect::<Vec<_>>()
    );
    rpc.checked(&["systemctl", "stop", "lab-ipc-peer.service"], 5)?;
    Ok(())
}

fn check_ipc_fixture(options: &Options, summary: &mut Value, console: &str) -> Result<()> {
    for marker in [
        "XEN_PVCLOCK_READY",
        "XEN_EVENTS_READY",
        "HERMIT_IPC_RUNNING_CLOCK",
        "HERMIT_KERNEL_READY",
        "HERMIT_IPC_CONNECTED",
        "HERMIT_IPC_TIMEOUT_OK",
        "HERMIT_IPC_REVOCATION_BUSY_OK",
        "XEN_IPC_RELEASED grants=0 maps=0",
        "HERMIT_IPC_PASS",
    ] {
        assertion(summary, marker, console.contains(marker))?;
    }
    let marker = match options.ipc_case.as_str() {
        "malformed" => "HERMIT_IPC_MALFORMED_OK",
        "peer-failure" => "HERMIT_IPC_PEER_FAILURE_OK",
        _ => "HERMIT_IPC_MASK_OK",
    };
    assertion(summary, marker, console.contains(marker))?;
    if options.ipc_case == "normal" {
        for marker in [
            "HERMIT_IPC_BACKPRESSURE_OK",
            "HERMIT_IPC_STATS requests=83 ",
            "HERMIT_IPC_CANCEL_OK",
        ] {
            assertion(summary, marker, console.contains(marker))?;
        }
    }
    Ok(())
}

/// Bind the isolated Linux packet peer before allowing the Hermit frontend to
/// send. The service manager owns the process across controller failures.
fn netfront_start(
    options: &Options,
    run: &Path,
    rpc: &mut Channel,
    child: &mut ManagedChild,
) -> Result<()> {
    let domid = rpc.checked(&["xl", "domid", "pvh-smoke"], 5)?;
    let domid: u16 = domid["stdout"]
        .as_str()
        .context("missing frontend domain")?
        .trim()
        .parse()?;
    let interface = format!("vif{domid}.0");
    let _ = rpc.exec(&["systemctl", "stop", "lab-net-peer.service"], 5);
    let _ = rpc.exec(&["systemctl", "reset-failed", "lab-net-peer.service"], 5);
    rpc.checked(&["rm", "-f", "/lab/net-peer.log"], 5)?;
    let start = rpc.checked(
        &[
            "systemd-run",
            "--unit=lab-net-peer",
            "--property=Type=exec",
            "--property=RemainAfterExit=yes",
            "--property=RuntimeMaxSec=120",
            "--property=TimeoutStopSec=2",
            "--property=StandardOutput=append:/lab/net-peer.log",
            "--property=StandardError=append:/lab/net-peer.log",
            "/inputs/net-peer",
            &interface,
            &options.net_case,
            &domid.to_string(),
        ],
        5,
    )?;
    record(run, "net-peer-start", &start)?;
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        check_alive(child)?;
        let log = rpc.exec(&["cat", "/lab/net-peer.log"], 5)?;
        if log["stdout"]
            .as_str()
            .unwrap_or_default()
            .contains("NET_PEER_READY")
        {
            break;
        }
        ensure!(
            Instant::now() < deadline,
            "Linux packet peer did not bind: {log}"
        );
        thread::sleep(Duration::from_millis(50));
    }
    // Same standard hotplug completion that a normal bridge script publishes;
    // this fixture uses only the bound netdev, with no bridge, route or IP stack.
    let hotplug = format!("/local/domain/0/backend/vif/{domid}/0/hotplug-status");
    let result = rpc.checked(&["xenstore-write", &hotplug, "connected"], 5)?;
    record(run, "net-hotplug-ready", &result)
}

/// Require byte exchange on both peers, explicit grant teardown and native peer
/// process success; a guest marker alone cannot pass the network fixture.
fn netfront_finish(
    options: &Options,
    run: &Path,
    summary: &mut Value,
    rpc: &mut Channel,
    console: &str,
) -> Result<()> {
    let retained = options.net_case == "retain-grant";
    for marker in ["XEN_NETFRONT_READY", "HERMIT_XEN_SHUTDOWN"] {
        assertion(summary, marker, console.contains(marker))?;
    }
    if retained {
        assertion(
            summary,
            "retained grant quarantines frontend without reuse",
            console.contains("HERMIT_NETFRONT_RETAINED_PASS"),
        )?;
        assertion(
            summary,
            "uncertain frontend resources stay charged",
            !console.contains("XEN_NETFRONT_RELEASED grants=0"),
        )?;
    } else {
        assertion(
            summary,
            "two explicit frontend lifetimes release all grants",
            console.matches("XEN_NETFRONT_RELEASED grants=0").count() == 2,
        )?;
        assertion(
            summary,
            "reconnected Ethernet exchange",
            console.contains("HERMIT_NETFRONT_EXCHANGE_PASS packets=600 rounds=2"),
        )?;
    }
    assertion(summary, "no Hermit panic", !console.contains("panicked at"))?;
    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        let status = rpc.checked(
            &[
                "systemctl",
                "show",
                "lab-net-peer.service",
                "-p",
                "ExecMainStatus",
                "-p",
                "ExecMainCode",
                "-p",
                "SubState",
            ],
            5,
        )?;
        if !status["stdout"]
            .as_str()
            .unwrap_or_default()
            .contains("SubState=running")
        {
            break status;
        }
        ensure!(
            Instant::now() < deadline,
            "packet peer did not complete cleanup"
        );
        thread::sleep(Duration::from_millis(20));
    };
    record(run, "net-peer-status", &status)?;
    let text = status["stdout"].as_str().unwrap_or_default();
    assertion(
        summary,
        "Linux packet peer exit success",
        text.contains("ExecMainStatus=0")
            && text.contains("ExecMainCode=1")
            && text.contains("SubState=exited"),
    )?;
    let log = rpc.checked(&["cat", "/lab/net-peer.log"], 5)?;
    record(run, "net-peer-console", &log)?;
    assertion(
        summary,
        "Linux packet peer exact frame exchange",
        log["stdout"]
            .as_str()
            .unwrap_or_default()
            .contains(if retained {
                "NET_PEER_RETAINED_PASS"
            } else {
                "NET_PEER_PASS packets=1200"
            }),
    )?;
    rpc.checked(&["systemctl", "stop", "lab-net-peer.service"], 5)?;
    Ok(())
}

/// Toolstack-confirmed client and its exact controller-issued backend lifetime.
struct NetworkClient {
    /// Private fixture name, used only inside this disposable laboratory.
    name: String,
    /// Actual domain returned by the native toolstack, checked against its request.
    domain: u16,
    /// Exact driver domain whose lab-owned XenStore records describe this lease.
    backend: u16,
    /// Nonreused local backend handle obtained over the authorized IPC channel.
    handle: u32,
}

/// Read a bounded console/peer log through dom0, preserving its recorded origin.
fn network_text(rpc: &mut Channel, path: &str) -> Result<String> {
    let value = rpc.exec(&["tail", "-c", "1048576", path], 5)?;
    Ok(value["stdout"].as_str().unwrap_or_default().to_owned())
}

/// Wait for positive fixture evidence without assuming a timed-out effect failed.
fn network_wait_text(
    rpc: &mut Channel,
    child: &mut ManagedChild,
    path: &str,
    marker: &str,
    seconds: u64,
) -> Result<String> {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    loop {
        check_alive(child)?;
        let text = network_text(rpc, path)?;
        if text.contains(marker) {
            return Ok(text);
        }
        ensure!(
            Instant::now() < deadline,
            "missing {marker} in {path}: {text}"
        );
        thread::sleep(Duration::from_millis(50));
    }
}

/// Issue one correlated root-controller command; a negative native result stays
/// negative. Ambiguous RPC/IPC failure aborts the lab rather than replaying it.
fn network_command(rpc: &mut Channel, arguments: &[&str]) -> Result<i32> {
    let mut command = vec!["/inputs/ipc-peer", "request"];
    command.extend_from_slice(arguments);
    let result = rpc.checked(&command, 10)?;
    result["stdout"]
        .as_str()
        .context("controller omitted result")?
        .trim()
        .parse()
        .context("native controller result")
}

/// Parse ordinary xl text into an authoritative actual domain ID.
fn network_domain(rpc: &mut Channel, name: &str) -> Result<u16> {
    let value = rpc.checked(&["xl", "domid", name], 5)?;
    value["stdout"]
        .as_str()
        .context("toolstack omitted domain")?
        .trim()
        .parse()
        .context("toolstack domain ID")
}

/// Create through the native upstream libxl SDK with an explicit free ID. The
/// process remains owned by systemd while it waits for backend readiness. Only
/// after observing its real frontend node does the trusted controller attach it.
fn network_create(
    run: &Path,
    rpc: &mut Channel,
    child: &mut ManagedChild,
    backend: u16,
    name: &str,
    requested: u16,
    hostile: Option<u32>,
) -> Result<NetworkClient> {
    let inputs = run.parent().context("cycle directory")?.join("inputs");
    let config_name = format!("{name}.cfg");
    let json_name = format!("{name}.json");
    let (kernel, ramdisk, extra) = if let Some(mode) = hostile {
        (
            "/inputs/net-hostile-kernel",
            "",
            format!(" -- {backend} {mode}"),
        )
    } else {
        (
            "/inputs/net-linux-kernel",
            "ramdisk = '/inputs/net-linux-initrd'\n",
            "console=hvc0 earlyprintk=xen panic=-1 rdinit=/init".into(),
        )
    };
    // The general-purpose Linux kernel plus its unpacked userspace initrd
    // needs more memory than the small Hermit hostile-input fixture.
    let memory = if hostile.is_some() { 128 } else { 256 };
    let cfg = format!(
        r#"name = '{name}'
 type = 'pvh'
 memory = {memory}
 vcpus = 1
 kernel = '{kernel}'
 {ramdisk}extra = {extra}
 vif = ['backend={backend},mac=02:16:3e:00:00:42,script=/etc/xen/scripts/true']
 on_poweroff = 'preserve'
 on_reboot = 'preserve'
 on_crash = 'preserve'
 "#,
        extra = serde_json::to_string(&extra)?
    );
    fs::write(inputs.join(&config_name), &cfg)?;
    fs::write(run.join(&config_name), &cfg)?;
    let dry = rpc.checked(
        &["xl", "create", "-n", &format!("/inputs/{config_name}")],
        10,
    )?;
    record(run, &format!("{name}-native-config"), &dry)?;
    let json: Value =
        serde_json::from_str(dry["stdout"].as_str().context("xl omitted native JSON")?)?;
    fs::write(inputs.join(&json_name), serde_json::to_vec_pretty(&json)?)?;
    fs::write(run.join(&json_name), serde_json::to_vec_pretty(&json)?)?;
    let unit = format!("lab-net-{name}");
    let _ = rpc.exec(&["systemctl", "stop", &unit], 5);
    let _ = rpc.exec(&["systemctl", "reset-failed", &unit], 5);
    let console = format!("/lab/xen-console/guest-{name}.log");
    rpc.checked(&["truncate", "-s", "0", &console], 5)?;
    let stdout = format!("--property=StandardOutput=append:/lab/create-{name}.log");
    let stderr = format!("--property=StandardError=append:/lab/create-{name}.log");
    let start = rpc.checked(
        &[
            "systemd-run",
            &format!("--unit={unit}"),
            "--property=Type=exec",
            "--property=RemainAfterExit=yes",
            "--property=RuntimeMaxSec=45",
            "--property=TimeoutStopSec=2",
            &stdout,
            &stderr,
            "/run/current-system/sw/bin/xen-lab-domain-create",
            &format!("/inputs/{json_name}"),
            &requested.to_string(),
        ],
        5,
    )?;
    record(run, &format!("{name}-create-start"), &start)?;
    let node = format!("/local/domain/{backend}/backend/vif/{requested}/0/frontend");
    let expected = format!("/local/domain/{requested}/device/vif/0");
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        check_alive(child)?;
        let frontend = rpc.exec(&["xenstore-read", &node], 5)?;
        if frontend["code"] == 0
            && frontend["stdout"]
                .as_str()
                .is_some_and(|value| value.trim() == expected)
        {
            break;
        }
        ensure!(
            Instant::now() < deadline,
            "native client {name} never published its frontend: {frontend}"
        );
        thread::sleep(Duration::from_millis(50));
    }
    let domain = network_domain(rpc, name)?;
    ensure!(
        domain == requested,
        "native toolstack domain differs from requested ID"
    );
    let handle = network_command(rpc, &["attach", &domain.to_string()])?;
    ensure!(
        handle > 0,
        "backend rejected explicit peer {domain}: {handle}"
    );
    loop {
        check_alive(child)?;
        let status = rpc.checked(
            &[
                "systemctl",
                "show",
                &unit,
                "-p",
                "SubState",
                "-p",
                "ExecMainStatus",
                "-p",
                "ExecMainCode",
            ],
            5,
        )?;
        let text = status["stdout"].as_str().unwrap_or_default();
        if text.contains("SubState=exited")
            && text.contains("ExecMainCode=1")
            && text.contains("ExecMainStatus=0")
        {
            record(run, &format!("{name}-create-complete"), &status)?;
            break;
        }
        ensure!(
            Instant::now() < deadline,
            "native libxl client creation did not complete: {status}"
        );
        thread::sleep(Duration::from_millis(50));
    }
    let configured = rpc.checked(&["xl", "list", "-l", name], 5)?;
    record(run, &format!("{name}-configured"), &configured)?;
    record(
        run,
        &format!("{name}-lease"),
        &json!({"domain":domain,"handle":handle,"requested":requested,"hostile":hostile}),
    )?;
    Ok(NetworkClient {
        name: name.into(),
        domain,
        backend,
        handle: handle as u32,
    })
}

/// Require client-side byte exchange as well as backend-side completion. A
/// shutdown or previous-cycle marker alone cannot establish connectivity.
fn network_client_pass(
    run: &Path,
    rpc: &mut Channel,
    child: &mut ManagedChild,
    client: &NetworkClient,
) -> Result<()> {
    let path = format!("/lab/xen-console/guest-{name}.log", name = client.name);
    let text = network_wait_text(rpc, child, &path, "NET_LINUX_CLIENT_PASS", 45)?;
    ensure!(
        text.contains("NET_CLIENT_PASS packets=600") && !text.contains("Kernel panic"),
        "client packet exchange failed: {text}"
    );
    fs::write(
        run.join(format!("{name}-console.txt", name = client.name)),
        text,
    )?;
    let marker = format!(
        "NETBACK_CLIENT_PASS peer={peer} handle={handle} packets=600",
        peer = client.domain,
        handle = client.handle
    );
    network_wait_text(
        rpc,
        child,
        "/lab/xen-console/guest-pvh-smoke.log",
        &marker,
        5,
    )?;
    Ok(())
}

/// Reconcile positive backend retirement before destroying/recreating a domain.
/// An already-closed response is accepted only with that exact handle's recorded
/// successful release, never by assuming an error means cleanup completed.
fn network_retire(
    run: &Path,
    rpc: &mut Channel,
    child: &mut ManagedChild,
    client: &NetworkClient,
) -> Result<()> {
    let result = network_command(rpc, &["detach", &client.handle.to_string()])?;
    ensure!(
        result == 0 || result == -22,
        "interface retirement failed: {result}"
    );
    let marker = format!(
        "XEN_NETBACK_RELEASED handle={handle} maps=0 ports=0",
        handle = client.handle
    );
    let text = network_wait_text(
        rpc,
        child,
        "/lab/xen-console/guest-pvh-smoke.log",
        &marker,
        5,
    )?;
    fs::write(
        run.join(format!("retired-{handle}.txt", handle = client.handle)),
        text,
    )?;
    // libxl_device.c's driver-domain removal waits for its hotplug manager
    // to remove the backend path. This minimal guest has no Linux hotplug
    // daemon: the trusted controller owns that record cleanup after positive
    // lease retirement, never as a substitute for withdrawing real resources.
    let back = format!(
        "/local/domain/{backend}/backend/vif/{peer}/0",
        backend = client.backend,
        peer = client.domain
    );
    let state = rpc.checked(&["xenstore-read", &format!("{back}/state")], 5)?;
    ensure!(
        state["stdout"]
            .as_str()
            .is_some_and(|text| text.trim() == "6"),
        "retired backend did not publish Closed"
    );
    let frontend = rpc.checked(&["xenstore-read", &format!("{back}/frontend")], 5)?;
    let expected = format!("/local/domain/{peer}/device/vif/0", peer = client.domain);
    ensure!(
        frontend["stdout"]
            .as_str()
            .is_some_and(|text| text.trim() == expected),
        "retired backend record belongs to another frontend"
    );
    let removed = rpc.checked(&["xenstore-rm", &back], 5)?;
    record(
        run,
        &format!("{name}-backend-record-removed", name = client.name),
        &removed,
    )?;
    let destroyed = rpc.checked(&["xl", "destroy", &client.name], 10)?;
    record(
        run,
        &format!("{name}-destroy", name = client.name),
        &destroyed,
    )
}

/// Exercise simultaneous normal Linux frontends, a paused peer, malformed ring
/// input, capacity retention, then a fresh guest reusing a retired domain ID.
/// Creation always uses upstream libxl; old leases retire before ID reuse.
fn netback_scenario(
    options: &Options,
    run: &Path,
    summary: &mut Value,
    rpc: &mut Channel,
    child: &mut ManagedChild,
) -> Result<()> {
    stage(run, summary, "netback-clients")?;
    network_wait_text(rpc, child, "/lab/peer.log", "NET_CONTROL_READY", 10)?;
    let backend = network_domain(rpc, "pvh-smoke")?;
    let a = network_create(run, rpc, child, backend, "net-client-a", 42, None)?;
    let b = network_create(run, rpc, child, backend, "net-client-b", 43, None)?;
    let stalled = network_create(run, rpc, child, backend, "net-stalled", 44, None)?;
    let hostile_mode = if options.net_case == "counter-overrun" {
        2
    } else {
        1
    };
    let hostile = network_create(
        run,
        rpc,
        child,
        backend,
        "net-hostile",
        45,
        Some(hostile_mode),
    )?;
    assertion(
        summary,
        "fixed backend capacity includes pending clients",
        network_command(rpc, &["attach", "999"])? == -16,
    )?;
    rpc.checked(&["xl", "unpause", &hostile.name], 5)?;
    let fault = network_wait_text(
        rpc,
        child,
        "/lab/xen-console/guest-pvh-smoke.log",
        &format!(
            "NETBACK_CLIENT_FAULT peer={peer} handle={handle}",
            peer = hostile.domain,
            handle = hostile.handle
        ),
        10,
    )?;
    fs::write(run.join("hostile-rejection-console.txt"), &fault)?;
    assertion(
        summary,
        "malformed peer quarantined before healthy clients run",
        fault.contains("NETBACK_CLIENT_FAULT"),
    )?;
    rpc.checked(&["xl", "unpause", &a.name], 5)?;
    rpc.checked(&["xl", "unpause", &b.name], 5)?;
    network_client_pass(run, rpc, child, &a)?;
    network_client_pass(run, rpc, child, &b)?;
    let paused = rpc.checked(&["xl", "list", &stalled.name], 5)?;
    record(run, "stalled-client-state", &paused)?;
    let text = paused["stdout"].as_str().unwrap_or_default();
    let still_paused = text
        .lines()
        .find(|line| line.starts_with(&format!("{name} ", name = stalled.name)))
        .and_then(|line| line.split_whitespace().nth(4))
        .is_some_and(|flags| flags.contains('p'));
    assertion(
        summary,
        "two healthy clients finish while another remains paused and one quarantined",
        still_paused,
    )?;
    let started = Instant::now();
    network_retire(run, rpc, child, &stalled)?;
    assertion(
        summary,
        "paused peer retirement does not await guest cooperation",
        started.elapsed() < Duration::from_secs(3),
    )?;
    network_retire(run, rpc, child, &a)?;
    network_retire(run, rpc, child, &b)?;
    assertion(
        summary,
        "quarantined peer stays charged after other slots free",
        network_command(rpc, &["attach", &hostile.domain.to_string()])? == -16,
    )?;
    // Pinned Xen 4.20.4 libxl_internal.h uses a 60-second recent-domid
    // exclusion. Honor it rather than changing the history or reuse policy.
    // Two seconds cover its whole-second timestamp comparison. Keep teardown
    // and cancellation responsive while the otherwise idle lab waits.
    stage(run, summary, "netback-domain-reuse-cooldown")?;
    let deadline = Instant::now() + Duration::from_secs(62);
    while Instant::now() < deadline {
        check_alive(child)?;
        thread::sleep(Duration::from_millis(100));
    }
    stage(run, summary, "netback-domain-reuse")?;
    let reused = network_create(run, rpc, child, backend, "net-reuse", a.domain, None)?;
    assertion(
        summary,
        "actual Xen domain ID reused with a fresh local lifetime",
        reused.domain == a.domain && reused.handle != a.handle,
    )?;
    let offers = network_text(rpc, "/lab/xen-console/guest-pvh-smoke.log")?;
    let slot_for = |handle: u32| -> Result<usize> {
        let marker = format!(
            "XEN_NETBACK_OFFER peer={peer} handle={handle} slot=",
            peer = a.domain
        );
        let line = offers
            .lines()
            .find_map(|line| line.trim().strip_prefix(&marker))
            .context("missing exact backend slot offer")?;
        line.trim().parse().context("backend slot index")
    };
    assertion(
        summary,
        "new lifetime reuses a safely retired mapping slot",
        slot_for(a.handle)? == slot_for(reused.handle)?,
    )?;
    assertion(
        summary,
        "retired handle cannot access replacement peer",
        network_command(rpc, &["probe", &a.handle.to_string()])? == -22,
    )?;
    rpc.checked(&["xl", "unpause", &reused.name], 5)?;
    network_client_pass(run, rpc, child, &reused)?;
    network_retire(run, rpc, child, &reused)?;
    assertion(
        summary,
        "controller completes only after usable leases retire",
        network_command(rpc, &["stop"])? == 0,
    )?;
    // The hostile peer's ID remains reserved until backend domain teardown. Its
    // mappings are deliberately retained and cannot be silently reused here.
    record(
        run,
        "netback-acceptance",
        &json!({"clients":[a.domain,b.domain],"stalled":stalled.domain,"quarantined":hostile.domain,"hostile_mode":hostile_mode,"reused_domain":reused.domain,"old_handle":a.handle,"new_handle":reused.handle,"packets":1800}),
    )
}

/// Tear down only private lab units/domains after the backend owner is destroyed.
/// This is also the bounded recovery path for a failed/incomplete fixture run.
fn netback_cleanup(rpc: &mut Channel) {
    for name in [
        "net-client-a",
        "net-client-b",
        "net-stalled",
        "net-hostile",
        "net-reuse",
    ] {
        let _ = rpc.exec(&["systemctl", "stop", &format!("lab-net-{name}")], 5);
        let _ = rpc.exec(&["xl", "destroy", name], 5);
    }
}

#[cfg(test)]
mod option_tests {
    use super::*;

    #[test]
    fn guest_resources_are_bounded_before_launch() {
        let parse = |args: &[&str]| Options::parse(args.iter().map(|s| (*s).into()).collect());
        for args in [
            &["--disk-mib", "0"][..],
            &["--disk-mib", "257"][..],
            &["--memory-mib", "0"][..],
            &["--memory-mib", "1025"][..],
            &["--disk-access", "ro"][..],
            &["--disk-access", "unexpected"][..],
        ] {
            assert!(parse(args).is_err());
        }
        let options = parse(&[
            "--guest",
            "block",
            "--disk-mib",
            "16",
            "--disk-access",
            "ro",
            "--memory-mib",
            "16",
        ])
        .unwrap();
        assert!(options.disk_read_only);
        assert_eq!(options.memory_mib, 16);
    }

    /// Network failure cases cannot accidentally select another guest mode.
    #[test]
    fn network_cases_preserve_explicit_scope() {
        let parse =
            |args: &[&str]| Options::parse(args.iter().map(|value| (*value).into()).collect());
        assert!(parse(&["--guest", "netfront", "--net-case", "retain-grant"]).is_ok());
        assert!(parse(&["--guest", "netback", "--net-case", "counter-overrun"]).is_ok());
        assert!(parse(&["--guest", "netback", "--net-case", "retain-grant"]).is_err());
        assert!(parse(&["--guest", "netfront", "--net-case", "counter-overrun"]).is_err());
    }

    #[test]
    fn external_service_requires_both_artifacts() {
        let parse = |args: &[&str]| Options::parse(args.iter().map(|s| (*s).into()).collect());
        assert!(parse(&["--guest", "service"]).is_err());
        assert!(parse(&["--guest", "service", "--kernel", "guest.elf"]).is_err());
        let service = parse(&[
            "--guest",
            "service",
            "--kernel",
            "guest.elf",
            "--peer",
            "peer",
            "--expect",
            "DONE",
            "--peer-expect",
            "PEER_DONE",
        ])
        .unwrap();
        assert_eq!(service.initrd.as_deref(), Some("none"));
        assert_eq!(service.expect, "DONE");
        assert_eq!(service.peer_expect, "PEER_DONE");
        assert!(parse(&["--guest", "ipc", "--peer", "peer"]).is_err());
        let args = [
            "--guest",
            "external",
            "--kernel",
            "guest.elf",
            "--peer",
            "peer",
            "--lab",
            "lab",
            "--vif",
            "script=/etc/xen/scripts/true",
            "--no-build",
        ];
        let external = parse(&args).unwrap();
        assert_eq!(external.lab.as_deref(), Some(Path::new("lab")));
        assert_eq!(
            external.vif.as_deref(),
            Some("script=/etc/xen/scripts/true")
        );
        assert!(parse(&args[..args.len() - 1]).is_err());
    }
}
