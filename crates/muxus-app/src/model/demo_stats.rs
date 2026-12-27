//! Invented readings of the demo hosts for the status bar (`MACHINES` and `sampleFor` of
//! `hack/capture-fakes.mjs`). The demo hosts are this computer underneath, so real readings
//! would show the hostname, system and memory of whoever takes the pictures.
//!
//! The capture's readings wobble with the clock; these do not, so that two pictures of a
//! scene carry the same numbers. The clock itself starts at the moment the documentation's
//! pictures were taken ([`DEMO_CLOCK_MS`]) and runs on from there.

use muxus_core::api::{
    CpuTime, DiskIoStats, DiskStats, HostStatsResponse, HostStatsSample, MemoryStats, NetworkStats,
};

const GIB: f64 = 1024. * 1024. * 1024.;

/// When the documentation's pictures were taken: 2026-12-22 15:06 UTC, which the capture's
/// own clock showed as 16:06. A host's uptime ends on the time of day, so this is what
/// makes web-01 read "Up 13d".
pub const DEMO_CLOCK_MS: i64 = 1_797_951_960_000;

/// What a host claims to be (one of `MACHINES`). Rates are per second.
struct Machine {
    name: &'static str,
    os: &'static str,
    kernel: &'static str,
    cores: u32,
    /// Busy share of all cores, 0 to 1.
    cpu: f64,
    load: [f64; 3],
    /// Memory in all and in use, GiB.
    memory: [f64; 2],
    /// The root file system in all and in use, GiB.
    disk: [f64; 2],
    received: f64,
    sent: f64,
    users: &'static [&'static str],
    /// Days up at midnight.
    days: f64,
}

const DEBIAN: &str = "Debian GNU/Linux 12 (bookworm)";
const DEBIAN_KERNEL: &str = "Linux 6.1.0-27-amd64";

const MACHINES: [Machine; 7] = [
    Machine {
        name: "local",
        os: "Ubuntu 24.04.1 LTS",
        kernel: "Linux 6.8.0-49-generic",
        cores: 12,
        cpu: 0.09,
        load: [0.62, 0.71, 0.66],
        memory: [32., 19.4],
        disk: [512., 231.],
        received: 48_000.,
        sent: 12_000.,
        users: &["ops"],
        days: 3.2,
    },
    Machine {
        name: "web-01",
        os: DEBIAN,
        kernel: DEBIAN_KERNEL,
        cores: 4,
        cpu: 0.21,
        load: [0.31, 0.28, 0.22],
        memory: [8., 4.9],
        disk: [80., 37.],
        received: 1_840_000.,
        sent: 2_610_000.,
        users: &["deploy"],
        days: 12.4,
    },
    Machine {
        name: "web-02",
        os: DEBIAN,
        kernel: DEBIAN_KERNEL,
        cores: 4,
        cpu: 0.17,
        load: [0.24, 0.26, 0.2],
        memory: [8., 5.3],
        disk: [80., 35.],
        received: 1_520_000.,
        sent: 2_190_000.,
        users: &["deploy"],
        days: 12.4,
    },
    Machine {
        name: "cache-01",
        os: "Ubuntu 22.04.5 LTS",
        kernel: "Linux 5.15.0-125-generic",
        cores: 2,
        cpu: 0.06,
        load: [0.08, 0.05, 0.04],
        memory: [4., 1.1],
        disk: [40., 11.],
        received: 420_000.,
        sent: 610_000.,
        users: &["deploy"],
        days: 41.7,
    },
    Machine {
        name: "bastion",
        os: "Alpine Linux v3.20",
        kernel: "Linux 6.6.58-0-virt",
        cores: 1,
        cpu: 0.02,
        load: [0.01, 0.02, 0.0],
        memory: [1., 0.72],
        disk: [10., 2.1],
        received: 9_000.,
        sent: 7_000.,
        users: &["jump", "jump"],
        days: 88.1,
    },
    Machine {
        name: "db-01",
        os: "Rocky Linux 9.4 (Blue Onyx)",
        kernel: "Linux 5.14.0-427.42.1.el9_4.x86_64",
        cores: 8,
        cpu: 0.34,
        load: [2.1, 1.88, 1.7],
        memory: [64., 21.6],
        disk: [1024., 702.],
        received: 3_100_000.,
        sent: 1_200_000.,
        users: &["postgres"],
        days: 27.9,
    },
    Machine {
        name: "build-01",
        os: "Ubuntu 24.04.1 LTS",
        kernel: "Linux 6.8.0-49-generic",
        cores: 16,
        cpu: 0.58,
        load: [7.9, 6.4, 5.1],
        memory: [64., 30.2],
        disk: [960., 512.],
        received: 6_400_000.,
        sent: 880_000.,
        users: &["ci"],
        days: 5.6,
    },
];

/// `MUXUS_THEME=dark`: the documentation's dark pictures are of another run of the capture
/// than the light ones, four minutes later, with other readings and another host key.
pub fn dark_run() -> bool {
    std::env::var("MUXUS_THEME").as_deref() == Ok("dark")
}

/// How far the moment a picture caught was from a host's usual readings: the capture's
/// wobble within 15% of them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Moment {
    /// Its busy share, of the usual one.
    pub busy: f64,
    /// What it sent, of the usual rate.
    pub sending: f64,
}

impl Moment {
    pub const USUAL: Moment = Moment {
        busy: 1.,
        sending: 1.,
    };
}

/// The reading of the host `name` at `now_ms` (`sampleFor`); a host the table does not
/// know reads as web-02, as the capture has it. `moment` is the one a picture caught.
pub fn demo_sample(name: &str, now_ms: i64, moment: Moment) -> HostStatsSample {
    let machine = MACHINES
        .iter()
        .find(|machine| machine.name == name)
        .unwrap_or(&MACHINES[2]);
    let seconds = now_ms as f64 / 1000.;
    // Counters only ever grow.
    let ticks = seconds * 100. * f64::from(machine.cores);
    let share = (machine.cpu * moment.busy).clamp(0., 1.);
    let bytes = |gib: f64| (gib * GIB).round() as u64;
    HostStatsSample {
        hostname: Some(if name == "local" { "workstation" } else { name }.to_string()),
        os: Some(machine.os.into()),
        kernel: Some(machine.kernel.into()),
        // Not rounded to the second as the capture's is: the rates divide by the time
        // between two readings.
        uptime_seconds: Some(machine.days * 86_400. + seconds.rem_euclid(86_400.)),
        cpu_time: Some(CpuTime {
            total: ticks,
            idle: ticks * (1. - share),
        }),
        cores: Some(machine.cores),
        load_average: Some(machine.load),
        memory: Some(MemoryStats {
            total_bytes: bytes(machine.memory[0]),
            available_bytes: bytes(machine.memory[0] - machine.memory[1]),
            swap_total_bytes: Some(bytes(2.)),
            swap_free_bytes: Some(bytes(1.8)),
        }),
        network: Some(NetworkStats {
            interface: "eth0".into(),
            received_bytes: (seconds * machine.received).round() as u64,
            sent_bytes: (seconds * machine.sent * moment.sending).round() as u64,
        }),
        users: Some(machine.users.iter().map(|user| user.to_string()).collect()),
        disk: Some(DiskStats {
            mount: "/".into(),
            total_bytes: bytes(machine.disk[0]),
            used_bytes: bytes(machine.disk[1]),
            available_bytes: bytes(machine.disk[0] - machine.disk[1]),
        }),
        disk_io: Some(DiskIoStats {
            read_bytes: (seconds * machine.received * 0.6).round() as u64,
            written_bytes: (seconds * machine.sent * 0.9).round() as u64,
        }),
        gpus: None,
    }
}

/// [`demo_sample`] as the answer of the statistics route.
pub fn demo_stats(name: &str, now_ms: i64, moment: Moment) -> HostStatsResponse {
    HostStatsResponse::Ok {
        sampled_at: now_ms,
        sample: demo_sample(name, now_ms, moment),
    }
}

/// The moment of web-01 each picture caught, its busy share against its usual 21%: the status
/// bars of the light pictures show 24% (`overview`), 20% (`panes`) and 23% (`sidebar`), those
/// of the dark ones 19%, 24% and 18%, and the dark `overview` a host that sends 2.6 MB/s.
pub fn scene_moment(scene: &str, dark: bool) -> Moment {
    let (busy, sending) = match (scene, dark) {
        ("overview", false) => (24., 1.),
        ("panes", false) => (20., 1.),
        ("sidebar", false) => (23., 1.),
        ("overview", true) => (19., 1.04),
        ("panes", true) => (24., 1.),
        ("sidebar", true) => (18., 1.),
        _ => (21., 1.),
    };
    Moment {
        busy: busy / 21.,
        sending,
    }
}

#[cfg(test)]
mod tests {
    use muxus_session::stats::view::{
        HostStatsView, format_bytes, format_percent, format_rate, format_uptime, host_stats_view,
        memory_used, timed_sample,
    };

    use super::*;

    /// What the status bar shows of `name` once its second reading is in, a second after
    /// the first (`hostStatsView`).
    fn demo_view(name: &str, moment: Moment) -> HostStatsView {
        let later = DEMO_CLOCK_MS + 1_000;
        let first = timed_sample(demo_sample(name, DEMO_CLOCK_MS, moment), DEMO_CLOCK_MS);
        let second = timed_sample(demo_sample(name, later, moment), later);
        host_stats_view(&second, Some(&first))
    }

    /// The status bar of the documentation's overview.
    #[test]
    fn web_01_reads_as_the_documented_status_bar() {
        let view = demo_view("web-01", scene_moment("overview", false));
        let sample = &view.sample;
        assert_eq!(sample.hostname.as_deref(), Some("web-01"));
        assert_eq!(sample.os.as_deref(), Some("Debian GNU/Linux 12 (bookworm)"));
        assert_eq!(format_percent(view.cpu.unwrap()), "24%");
        let memory = sample.memory.unwrap();
        assert_eq!(
            format!(
                "{} / {}",
                format_bytes(memory_used(&memory) as f64),
                format_bytes(memory.total_bytes as f64)
            ),
            "4.9 GB / 8 GB"
        );
        let disk = sample.disk.as_ref().unwrap();
        assert_eq!(
            format_percent(disk.used_bytes as f64 / disk.total_bytes as f64),
            "46%"
        );
        assert_eq!(format_rate(view.receive_rate.unwrap()), "1.8 MB/s");
        assert_eq!(format_rate(view.send_rate.unwrap()), "2.5 MB/s");
        assert_eq!(format_uptime(sample.uptime_seconds.unwrap()), "13d");
        assert_eq!(sample.users.as_ref().map(Vec::len), Some(1));
        // The other pictures of web-01 caught other moments.
        for (scene, dark, cpu, sent) in [
            ("panes", false, "20%", "2.5 MB/s"),
            ("sidebar", false, "23%", "2.5 MB/s"),
            ("tab-menu", false, "21%", "2.5 MB/s"),
            ("overview", true, "19%", "2.6 MB/s"),
            ("panes", true, "24%", "2.5 MB/s"),
            ("sidebar", true, "18%", "2.5 MB/s"),
        ] {
            let view = demo_view("web-01", scene_moment(scene, dark));
            assert_eq!(format_percent(view.cpu.unwrap()), cpu, "{scene}");
            assert_eq!(format_rate(view.send_rate.unwrap()), sent, "{scene}");
            assert_eq!(format_rate(view.receive_rate.unwrap()), "1.8 MB/s");
        }
    }

    #[test]
    fn a_host_the_table_does_not_know_reads_as_web_02_under_its_own_name() {
        let sample = demo_sample("lab-leaf-01", DEMO_CLOCK_MS, Moment::USUAL);
        assert_eq!(sample.hostname.as_deref(), Some("lab-leaf-01"));
        assert_eq!(
            sample.memory,
            demo_sample("web-02", DEMO_CLOCK_MS, Moment::USUAL).memory
        );
        assert_eq!(
            demo_sample("local", DEMO_CLOCK_MS, Moment::USUAL)
                .hostname
                .as_deref(),
            Some("workstation")
        );
    }
}
