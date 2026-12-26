//! Port of `tests/unit/client/securecrt-import.test.ts`.

use muxus_core::api::HostBlockOptions;
use muxus_core::protocol::{
    SavedHostSessionProfile, SerialFlowControl, SerialParity, SerialProfile, StopBits,
    TelnetProfile,
};
use muxus_import::{
    ImportedAuthMode, ImportedCommandButton, ImportedSession, ImportedSshStorage,
    ImportedTelnetSession, MAX_SECURECRT_IMPORT_BYTES, PortableHostMetadata, PortableSshHost,
    SecureCrtSendString, SkippedImportedCommand, parse_securecrt_button, parse_securecrt_sessions,
    securecrt_connections, securecrt_send_string,
};
use muxus_store::prefs::state::LocalShellProfileConfig;

const EXPORT: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<VanDyke version="3.0">
  <key name="Security"><string name="Passphrase">encrypted-secret</string></key>
  <key name="Sessions">
    <key name="Customers &amp; labs">
      <key name="Europe">
        <key name="Core router">
          <dword name="Is Session">1</dword>
          <string name="Protocol Name">SSH2</string>
          <string name="Hostname">router.example.test</string>
          <string name="Username">deploy</string>
          <dword name="[SSH2] Port">2222</dword>
          <string name="SSH2 Authentications V2">keyboard-interactive,password,gssapi</string>
          <string name="Password V2">encrypted-password</string>
          <string name="Identity Filename V2">/private/key/that/must/not/import</string>
        </key>
        <key name="Core router">
          <dword name="Is Session">1</dword>
          <string name="Protocol Name">SSH2</string>
          <string name="Hostname">key.example.test</string>
          <string name="Username">root</string>
          <dword name="[SSH2] Port">70000</dword>
          <string name="SSH2 Authentications V2">publickey,password</string>
        </key>
      </key>
      <key name="Bench console">
        <dword name="Is Session">1</dword>
        <string name="Protocol Name">Serial</string>
        <string name="Mac Com Port">/dev/cu.usbserial-1234</string>
        <dword name="Mac Baud Rate">9600</dword>
        <dword name="Mac Data Bits">7</dword>
        <dword name="Mac Stop Bits">2</dword>
        <dword name="Mac Parity">2</dword>
        <dword name="Mac CTS Flow">1</dword>
        <dword name="Mac XON Flow">1</dword>
      </key>
      <key name="Empty folder"/>
    </key>
    <key name="Local terminal">
      <dword name="Is Session">1</dword>
      <string name="Protocol Name">Local Shell</string>
    </key>
    <key name="Broken SSH">
      <dword name="Is Session">1</dword>
      <string name="Protocol Name">SSH2</string>
      <string name="Hostname"/>
    </key>
  </key>
  <key name="Files">
    <key name="File 0"><binary name="Contents">private-key-bytes</binary></key>
  </key>
</VanDyke>"#;

#[test]
fn reads_nested_ssh_and_serial_sessions_while_counting_unsupported_entries() {
    let parsed = parse_securecrt_sessions(EXPORT).expect("parsed");

    assert_eq!(parsed.ignored_count, 1);
    let skipped: Vec<_> = parsed
        .skipped_sessions
        .iter()
        .map(|skipped| {
            (
                skipped.name.as_str(),
                skipped.folder.as_deref(),
                skipped.reason.as_str(),
            )
        })
        .collect();
    assert_eq!(
        skipped,
        [("Broken SSH", None, "SSH session has no hostname")]
    );
    assert_eq!(parsed.sessions.len(), 4);
    let ImportedSession::Ssh(first) = &parsed.sessions[0] else {
        panic!("not SSH");
    };
    assert_eq!(first.name, "Core router");
    assert_eq!(first.alias, "Core-router");
    assert_eq!(first.host, "router.example.test");
    assert_eq!(first.port, 2222);
    assert_eq!(first.username.as_deref(), Some("deploy"));
    assert_eq!(first.folder.as_deref(), Some("Customers & labs/Europe"));
    assert_eq!(first.auth_mode, ImportedAuthMode::Password);
    let ImportedSession::Ssh(second) = &parsed.sessions[1] else {
        panic!("not SSH");
    };
    assert_eq!(second.alias, "Core-router-2");
    assert_eq!(second.host, "key.example.test");
    assert_eq!(second.port, 22);
    assert_eq!(second.auth_mode, ImportedAuthMode::Key);
    let ImportedSession::Serial(serial) = &parsed.sessions[2] else {
        panic!("not serial");
    };
    assert_eq!(serial.name, "Bench console");
    assert_eq!(serial.path, "/dev/cu.usbserial-1234");
    assert_eq!(serial.baud_rate, 9600);
    assert_eq!(serial.data_bits, 7);
    assert_eq!(serial.stop_bits, StopBits::Two);
    assert_eq!(serial.parity, SerialParity::Even);
    assert_eq!(serial.flow_control, SerialFlowControl::Hardware);
    assert_eq!(serial.folder.as_deref(), Some("Customers & labs"));
    assert!(serial.profile_id.starts_with("securecrt-serial-"));
    let ImportedSession::Local(local) = &parsed.sessions[3] else {
        panic!("not a local shell");
    };
    assert_eq!(local.name, "Local terminal");
    assert_eq!(local.shell, "");
    assert!(local.args.is_empty());
    assert_eq!(local.cwd, "");
    assert!(local.profile_id.starts_with("securecrt-local-"));
}

#[test]
fn uses_unprefixed_serial_fields_and_software_flow_control_fallbacks() {
    let parsed = parse_securecrt_sessions(
        r#"
      <VanDyke><key name="Sessions"><key name="Console">
        <dword name="Is Session">1</dword>
        <string name="Protocol Name">Serial</string>
        <string name="Com Port">COM4</string>
        <dword name="Baud Rate">115200</dword>
        <dword name="Data Bits">8</dword>
        <dword name="Stop Bits">1</dword>
        <dword name="Parity">4</dword>
        <dword name="XON Flow">1</dword>
      </key></key></VanDyke>
    "#,
    )
    .expect("parsed");

    let ImportedSession::Serial(serial) = &parsed.sessions[0] else {
        panic!("not serial");
    };
    assert_eq!(serial.path, "COM4");
    assert_eq!(serial.baud_rate, 115_200);
    assert_eq!(serial.data_bits, 8);
    assert_eq!(serial.stop_bits, StopBits::OnePointFive);
    assert_eq!(serial.parity, SerialParity::Space);
    assert_eq!(serial.flow_control, SerialFlowControl::Software);
}

#[test]
fn produces_deterministic_serial_identities() {
    let serial_id = || {
        parse_securecrt_sessions(EXPORT)
            .expect("parsed")
            .sessions
            .iter()
            .find(|session| matches!(session, ImportedSession::Serial(_)))
            .map(|session| session.id().to_owned())
    };
    assert_eq!(serial_id(), serial_id());
}

#[test]
fn rejects_dangerous_oversized_and_unrelated_xml() {
    let error = |text: &str| parse_securecrt_sessions(text).unwrap_err().to_string();
    assert!(error("<!DOCTYPE x><VanDyke/>").contains("declarations or entities"));
    assert!(error("<Other/>").contains("valid SecureCRT"));
    assert!(error("<VanDyke/>").contains("Sessions or Button Bars section"));
    assert!(error("<VanDyke><key></VanDyke>").contains("malformed"));
    assert!(error(&"x".repeat(MAX_SECURECRT_IMPORT_BYTES + 1)).contains("20 MB"));
}

#[test]
fn accepts_a_file_that_only_contains_local_shell_sessions() {
    let parsed = parse_securecrt_sessions(
        r#"
      <VanDyke><key name="Sessions"><key name="Shell">
        <dword name="Is Session">1</dword>
        <string name="Protocol Name">Local Shell</string>
      </key></key></VanDyke>
    "#,
    )
    .expect("parsed");
    assert_eq!(parsed.sessions.len(), 1);
    let ImportedSession::Local(local) = &parsed.sessions[0] else {
        panic!("not a local shell");
    };
    assert_eq!(local.name, "Shell");
}

#[test]
fn rejects_files_without_a_supported_complete_session() {
    let error = parse_securecrt_sessions(
        r#"
        <VanDyke><key name="Sessions"><key name="Broken">
          <dword name="Is Session">1</dword>
          <string name="Protocol Name">SSH2</string>
        </key></key></VanDyke>
      "#,
    )
    .unwrap_err();
    assert_eq!(
        error.to_string(),
        "No supported SSH, Telnet, serial or local-shell sessions were found in this SecureCRT file."
    );
}

#[test]
fn maps_shell_path_arguments_and_starting_folder_from_securecrt() {
    let parsed = parse_securecrt_sessions(
        r#"
      <VanDyke><key name="Sessions"><key name="lab"><key name="Dev shell">
        <dword name="Is Session">1</dword>
        <string name="Protocol Name">Local Shell</string>
        <string name="Shell Path">/bin/bash</string>
        <string name="Shell Arguments">-l -i</string>
        <string name="Local Shell Initial Folder">/home/deploy</string>
      </key></key></key></VanDyke>
    "#,
    )
    .expect("parsed");
    let ImportedSession::Local(local) = &parsed.sessions[0] else {
        panic!("not a local shell");
    };
    assert_eq!(local.name, "Dev shell");
    assert_eq!(local.folder.as_deref(), Some("lab"));
    assert_eq!(local.shell, "/bin/bash");
    assert_eq!(local.args, ["-l", "-i"]);
    assert_eq!(local.cwd, "/home/deploy");

    // The profile is named with its folder.
    let portable = securecrt_connections(&parsed.sessions, ImportedSshStorage::default());
    assert_eq!(portable.local_shell_profiles[0].name, "lab/Dev shell");
}

#[test]
fn maps_reviewed_sessions_without_copying_secrets_or_file_paths() {
    let parsed = parse_securecrt_sessions(EXPORT).expect("parsed");
    let portable = securecrt_connections(&parsed.sessions, ImportedSshStorage::default());

    let metadata = PortableHostMetadata {
        display_name: Some("Core router".to_owned()),
        group: Some("Customers & labs/Europe".to_owned()),
        ..PortableHostMetadata::default()
    };
    assert_eq!(
        portable.ssh_hosts,
        [
            PortableSshHost {
                alias: "Core-router".to_owned(),
                aliases: vec!["Core-router".to_owned()],
                description: Some("Imported from SecureCRT.".to_owned()),
                options: HostBlockOptions {
                    hostname: Some("router.example.test".to_owned()),
                    user: Some("deploy".to_owned()),
                    port: Some(2222),
                    password_only: Some(true),
                    ..HostBlockOptions::default()
                },
                metadata: Some(metadata.clone()),
            },
            PortableSshHost {
                alias: "Core-router-2".to_owned(),
                aliases: vec!["Core-router-2".to_owned()],
                description: Some("Imported from SecureCRT.".to_owned()),
                options: HostBlockOptions {
                    hostname: Some("key.example.test".to_owned()),
                    user: Some("root".to_owned()),
                    ..HostBlockOptions::default()
                },
                metadata: Some(metadata),
            },
        ]
    );
    assert_eq!(portable.saved_hosts.len(), 1);
    let serial = &portable.saved_hosts[0];
    assert!(serial.id.starts_with("securecrt-serial-"));
    assert_eq!(serial.name, "Bench console");
    assert_eq!(
        serial.profile,
        SavedHostSessionProfile::Serial(SerialProfile {
            baud_rate: 9600,
            data_bits: 7,
            stop_bits: StopBits::Two,
            parity: SerialParity::Even,
            flow_control: SerialFlowControl::Hardware,
            ..SerialProfile::new("/dev/cu.usbserial-1234")
        })
    );
    assert_eq!(
        serial.metadata,
        PortableHostMetadata::in_group(Some("Customers & labs"))
    );
    assert_eq!(portable.local_shell_profiles.len(), 1);
    let local = &portable.local_shell_profiles[0];
    assert!(local.id.starts_with("securecrt-local-"));
    assert_eq!(
        *local,
        LocalShellProfileConfig {
            id: local.id.clone(),
            name: "Local terminal".to_owned(),
            ..LocalShellProfileConfig::default()
        }
    );
    let json = serde_json::to_string(&portable).expect("JSON");
    assert!(!json.contains("encrypted"));
    assert!(!json.contains("/private/key"));
    assert!(!json.contains("private-key-bytes"));
}

#[test]
fn stores_ssh_sessions_alongside_native_serial_profiles_when_requested() {
    let parsed = parse_securecrt_sessions(EXPORT).expect("parsed");
    let portable = securecrt_connections(&parsed.sessions, ImportedSshStorage::Muxus);

    assert!(portable.ssh_hosts.is_empty());
    let router = portable
        .saved_hosts
        .iter()
        .find(|host| host.id.starts_with("securecrt-ssh-") && host.name == "Core router")
        .expect("router");
    let SavedHostSessionProfile::Ssh(profile) = &router.profile else {
        panic!("not SSH");
    };
    assert_eq!(profile.target, "router.example.test");
    assert_eq!(profile.use_config, Some(false));
    assert_eq!(profile.user.as_deref(), Some("deploy"));
    assert_eq!(profile.port, Some(2222));
    assert_eq!(profile.password_only, Some(true));
    assert_eq!(
        router.metadata,
        PortableHostMetadata::in_group(Some("Customers & labs/Europe"))
    );
    assert!(
        portable
            .saved_hosts
            .iter()
            .any(|host| host.id.starts_with("securecrt-serial-")
                && matches!(host.profile, SavedHostSessionProfile::Serial(_)))
    );
}

// Shaped like a SecureCRT 9.7 export: templates at the root, Telnet and SSH
// sessions naming their bar, and a ButtonBarV5 key with one array per bar.
const BAR_EXPORT: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<VanDyke version="3.0">
  <key name="Sessions">
    <key name="Edge">
      <key name="PE1">
        <dword name="Is Session">1</dword>
        <string name="Protocol Name">SSH2</string>
        <string name="Hostname">pe1.example.test</string>
        <dword name="[SSH2] Port">22</dword>
        <string name="User Button Bar Name">Junos</string>
      </key>
      <key name="Looking glass">
        <dword name="Is Session">1</dword>
        <string name="Protocol Name">Telnet</string>
        <string name="Hostname">lg.example.test</string>
        <dword name="Port">2323</dword>
        <string name="User Button Bar Name">Deleted bar</string>
        <array name="Login Script V4"><string>03:encrypted-step</string></array>
      </key>
    </key>
    <key name="Default">
      <dword name="Is Session">1</dword>
      <string name="Protocol Name">SSH2</string>
    </key>
    <key name="Default_Serial">
      <dword name="Is Session">1</dword>
      <string name="Protocol Name">Serial</string>
    </key>
  </key>
  <key name="ButtonBarV5">
    <array name="Junos">
      <string>SEND,show config | display set | match ,show config,,,0,1,</string>
      <string>SEND,deactivate term A\\n\r\ndeactivate term B\\n,Disable,,,0,1,Turns both terms off,</string>
      <string>SEND,ena\r\pSECRET\r,enable,,,0,5,</string>
      <string>MENU_TOGGLE_KEYWORD_HIGHLIGHTING,,Highlight on/off,,,0,0,</string>
    </array>
    <array name="Tools">
      <string>SEND,echo a,b\r,echo,,,0,2,</string>
    </array>
  </key>
</VanDyke>"#;

fn button(
    label: &str,
    command: &str,
    send_enter: bool,
    warnings: &[&str],
) -> ImportedCommandButton {
    ImportedCommandButton {
        label: label.to_owned(),
        command: command.to_owned(),
        send_enter,
        warnings: warnings
            .iter()
            .map(|warning| (*warning).to_owned())
            .collect(),
    }
}

fn skipped(label: &str, reason: &str) -> SkippedImportedCommand {
    SkippedImportedCommand {
        label: label.to_owned(),
        reason: reason.to_owned(),
    }
}

#[test]
fn imports_telnet_skips_templates_silently_and_links_hosts_to_bars_in_the_file() {
    let parsed = parse_securecrt_sessions(BAR_EXPORT).expect("parsed");

    assert_eq!(parsed.ignored_count, 0);
    assert_eq!(parsed.sessions.len(), 2);
    let ImportedSession::Ssh(pe1) = &parsed.sessions[0] else {
        panic!("not SSH");
    };
    assert_eq!(pe1.name, "PE1");
    assert_eq!(pe1.folder.as_deref(), Some("Edge"));
    assert_eq!(
        pe1.command_button_group.as_deref(),
        Some(parsed.command_bars[0].id.as_str())
    );
    let ImportedSession::Telnet(telnet) = &parsed.sessions[1] else {
        panic!("not Telnet");
    };
    assert!(telnet.id.starts_with("securecrt-telnet-"));
    assert_eq!(
        *telnet,
        ImportedTelnetSession {
            id: telnet.id.clone(),
            name: "Looking glass".to_owned(),
            host: "lg.example.test".to_owned(),
            port: 2323,
            folder: Some("Edge".to_owned()),
            command_button_group: None,
        }
    );
    let names: Vec<&str> = parsed
        .command_bars
        .iter()
        .map(|bar| bar.name.as_str())
        .collect();
    assert_eq!(names, ["Junos", "Tools"]);
    assert!(!parsed.command_bars.iter().any(|bar| bar.is_default()));
    let default_only = parse_securecrt_sessions(
        r#"<VanDyke><key name="ButtonBarV5"><array name="Default"><string>SEND,x,x,,,0,1,</string></array></key></VanDyke>"#,
    )
    .expect("parsed");
    assert!(default_only.command_bars[0].is_default());
    assert!(parsed.command_bars[0].id.starts_with("securecrt-bar-"));
    assert_eq!(
        parse_securecrt_sessions(BAR_EXPORT)
            .expect("parsed")
            .command_bars[0]
            .id,
        parsed.command_bars[0].id
    );
}

#[test]
fn keeps_root_sessions_that_only_look_like_templates_and_leaves_the_default_bar_unlinked() {
    let parsed = parse_securecrt_sessions(
        r#"<VanDyke>
      <key name="Sessions">
        <key name="Default_gw">
          <dword name="Is Session">1</dword>
          <string name="Protocol Name">SSH2</string>
          <string name="Hostname">gw.example.test</string>
          <string name="User Button Bar Name">Default</string>
        </key>
        <key name="Default_Local Shell">
          <dword name="Is Session">1</dword>
          <string name="Protocol Name">LocalShell</string>
        </key>
      </key>
      <key name="ButtonBarV5">
        <array name="Default"><string>SEND,uptime\r\n,uptime,,,0,1,</string></array>
      </key>
    </VanDyke>"#,
    )
    .expect("parsed");

    assert_eq!(parsed.sessions.len(), 1);
    let ImportedSession::Ssh(gateway) = &parsed.sessions[0] else {
        panic!("not SSH");
    };
    assert_eq!(gateway.name, "Default_gw");
    assert_eq!(gateway.host, "gw.example.test");
    assert_eq!(gateway.command_button_group, None);
    assert!(parsed.skipped_sessions.is_empty());
}

#[test]
fn links_sessions_to_bars_whose_names_were_shortened() {
    let long = "B".repeat(90);
    let parsed = parse_securecrt_sessions(&format!(
        r#"<VanDyke>
      <key name="Sessions">
        <key name="r1">
          <dword name="Is Session">1</dword>
          <string name="Protocol Name">Telnet</string>
          <string name="Hostname">r1.example.test</string>
          <string name="User Button Bar Name">{long}</string>
        </key>
      </key>
      <key name="ButtonBarV5"><array name="{long}"><string>SEND,x,x,,,0,1,</string></array></key>
    </VanDyke>"#
    ))
    .expect("parsed");

    assert_eq!(parsed.command_bars[0].name.len(), 80);
    assert_eq!(
        parsed.sessions[0].command_button_group(),
        Some(parsed.command_bars[0].id.as_str())
    );
}

#[test]
fn converts_send_string_buttons_and_explains_what_cannot_be_carried_over() {
    let parsed = parse_securecrt_sessions(BAR_EXPORT).expect("parsed");
    let [junos, tools] = parsed.command_bars.as_slice() else {
        panic!("two bars");
    };

    assert_eq!(
        junos.buttons,
        [
            button(
                "show config",
                "show config | display set | match ",
                false,
                &[]
            ),
            button(
                "Disable",
                "deactivate term A\\n\ndeactivate term B\\n",
                false,
                &[]
            ),
            button(
                "enable",
                "ena\nSECRET",
                true,
                &["One-second pauses (\\p) were removed"]
            ),
        ]
    );
    assert_eq!(
        junos.skipped,
        [skipped(
            "Highlight on/off",
            "Menu function MENU_TOGGLE_KEYWORD_HIGHLIGHTING has no Muxus equivalent"
        )]
    );
    assert_eq!(
        tools.buttons,
        [button(
            "echo",
            "echo a,b",
            true,
            &["The command contains commas; check that the label was read correctly"]
        )]
    );
}

#[test]
fn writes_telnet_hosts_and_bar_links_into_the_portable_restore_format() {
    let parsed = parse_securecrt_sessions(BAR_EXPORT).expect("parsed");
    let bar_id = parsed.command_bars[0].id.clone();
    let portable = securecrt_connections(&parsed.sessions, ImportedSshStorage::Muxus);

    assert_eq!(portable.saved_hosts.len(), 2);
    assert_eq!(portable.saved_hosts[0].name, "PE1");
    assert_eq!(
        portable.saved_hosts[0].metadata,
        PortableHostMetadata {
            group: Some("Edge".to_owned()),
            command_button_group: Some(bar_id),
            ..PortableHostMetadata::default()
        }
    );
    let telnet = &portable.saved_hosts[1];
    assert!(telnet.id.starts_with("securecrt-telnet-"));
    assert_eq!(telnet.name, "Looking glass");
    assert_eq!(
        telnet.profile,
        SavedHostSessionProfile::Telnet(TelnetProfile {
            profile_id: None,
            host: "lg.example.test".to_owned(),
            port: 2323,
        })
    );
    assert_eq!(
        telnet.metadata,
        PortableHostMetadata::in_group(Some("Edge"))
    );
    assert!(
        !serde_json::to_string(&portable)
            .expect("JSON")
            .contains("encrypted-step")
    );
}

#[test]
fn accepts_an_export_that_only_carries_button_bars() {
    let parsed = parse_securecrt_sessions(
        r#"<VanDyke><key name="ButtonBarV5"><array name="Only"><string>SEND,uptime\r,up,,,0,1,</string></array></key></VanDyke>"#,
    )
    .expect("parsed");
    assert!(parsed.sessions.is_empty());
    assert_eq!(
        parsed.command_bars[0].buttons,
        [button("up", "uptime", true, &[])]
    );
}

fn sent(command: &str, send_enter: bool, warnings: &[&str]) -> SecureCrtSendString {
    SecureCrtSendString {
        command: command.to_owned(),
        send_enter,
        warnings: warnings
            .iter()
            .map(|warning| (*warning).to_owned())
            .collect(),
    }
}

#[test]
fn expands_control_escapes_octal_codes_and_literal_backslashes() {
    assert_eq!(
        securecrt_send_string(r"a\tb\ec\bd\134e\\f\r\n"),
        sent("a\tb\u{1b}c\u{8}d\\e\\f", true, &[])
    );
    assert_eq!(
        securecrt_send_string(r"one\rtwo\r"),
        sent("one\ntwo", true, &[])
    );
}

#[test]
fn drops_client_placeholders_clipboard_paste_and_unknown_escapes_with_a_warning() {
    assert_eq!(
        securecrt_send_string(r"\u@\c \v\q"),
        sent(
            "@ ",
            false,
            &[
                "The session username placeholder (\\u) was removed",
                "The computer name placeholder (\\c) was removed",
                "Clipboard paste (\\v) was removed",
                "Unknown escape \\q was removed",
            ]
        )
    );
}

#[test]
fn rejects_malformed_and_empty_buttons() {
    assert_eq!(
        parse_securecrt_button("SEND,only two"),
        Err(skipped("SEND", "Unrecognized button format"))
    );
    assert_eq!(
        parse_securecrt_button("SEND,,blank,,,0,1,"),
        Err(skipped("blank", "Button sends nothing"))
    );
    assert_eq!(
        parse_securecrt_button("RUN_SCRIPT,/tmp/x.py,run,,,0,1,"),
        Err(skipped("run", "“RUN_SCRIPT” buttons are not supported"))
    );
}
