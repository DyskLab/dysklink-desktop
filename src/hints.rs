//! What outside DyskLink keeps phones from reaching this PC, and what to do about it: the firewall, and on Windows a
//! network set to Public. Each hint shows only when it applies, with a command or a button, and is checked again
//! whenever the window gets focus. Also what control from a phone needs: on Wayland the desktop's permission, and on
//! Linux playerctl for the media remote.

use crate::input::Route;
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Default)]
pub struct HintData {
    pub title: String,
    pub body: String,
    pub command: String,
    pub link_label: String,
    pub link: String,
    /// A button DyskLink handles itself, by [action]; empty for none.
    pub action_label: String,
    pub action: String,
}

/// The hint button that asks the Wayland desktop for control again.
pub const ACTION_ALLOW_INPUT: &str = "allow-input";

/// This PC as the checks see it.
pub struct Host<'a> {
    pub windows: bool,
    /// Whether a program is installed, looked up on the PATH and in sbin.
    pub on_path: &'a dyn Fn(&str) -> bool,
    /// Some(true) when a connected network is Public (Windows only).
    pub public_network: Option<bool>,
    pub port: u16,
}

/// The hints for when no phone is connected.
pub fn connect(host: &Host) -> Vec<HintData> {
    let mut hints = Vec::new();
    if host.windows {
        if host.public_network == Some(true) {
            hints.push(HintData {
                title: "This network is set to Public".into(),
                body: "Windows blocks phones from reaching DyskLink on Public networks. Make it Private: Settings, Network & internet, \
                       your Wi-Fi or Ethernet, then Network profile type: Private."
                    .into(),
                link_label: "Open network settings".into(),
                link: "ms-settings:network-status".into(),
                ..Default::default()
            });
        }
        hints.push(HintData {
            title: "Phone can't find this PC?".into(),
            body: "Windows Firewall may be blocking DyskLink. In Windows Security, Firewall & network protection, Allow an app through \
                   firewall: tick Private for DyskLink. Then try again on the phone."
                .into(),
            link_label: "Open firewall settings".into(),
            link: "windowsdefender://network".into(),
            ..Default::default()
        });
    } else if (host.on_path)("ufw") {
        hints.push(HintData {
            title: "Phone can't find this PC?".into(),
            body:
                "If the ufw firewall is on, it blocks phones. Allow DyskLink's port and discovery:"
                    .into(),
            command: format!(
                "sudo ufw allow {}/tcp && sudo ufw allow 5353/udp",
                host.port
            ),
            ..Default::default()
        });
    } else if (host.on_path)("firewall-cmd") {
        hints.push(HintData {
            title: "Phone can't find this PC?".into(),
            body: "If firewalld is on, it blocks phones. Allow DyskLink's port and discovery:".into(),
            command: format!("sudo firewall-cmd --permanent --add-port={}/tcp --add-service=mdns && sudo firewall-cmd --reload", host.port),
            ..Default::default()
        });
    }
    hints
}

/// What control from a phone sees of this PC.
pub struct ControlHost<'a> {
    pub linux: bool,
    pub route: Route,
    pub on_path: &'a dyn Fn(&str) -> bool,
    /// `XDG_CURRENT_DESKTOP`, for which portal to install.
    pub desktop: String,
}

/// The install command for [package] with this Linux's package manager, or None when it's none of the usual ones.
pub fn install_command(on_path: &dyn Fn(&str) -> bool, package: &str) -> Option<String> {
    [
        ("apt", "sudo apt install"),
        ("dnf", "sudo dnf install"),
        ("pacman", "sudo pacman -S"),
        ("zypper", "sudo zypper install"),
    ]
    .iter()
    .find(|(tool, _)| on_path(tool))
    .map(|(_, install)| format!("{install} {package}"))
}

/// Lets the logged-in user write to /dev/uinput, for Wayland desktops without the Remote Desktop portal.
const UINPUT_RULE: &str = "echo 'KERNEL==\"uinput\", GROUP=\"input\", MODE=\"0660\", OPTIONS+=\"static_node=uinput\"' | sudo tee /etc/udev/rules.d/60-dysklink-uinput.rules && sudo udevadm control --reload && sudo udevadm trigger && sudo usermod -aG input $USER";

/// The hints under "Phones can control this PC", while it's on.
pub fn control(host: &ControlHost) -> Vec<HintData> {
    let mut hints = Vec::new();
    match &host.route {
        Route::Ready => {}
        Route::NeedsPermission { asking: true, .. } => hints.push(HintData {
            title: "Waiting for your answer".into(),
            body: "Your desktop is asking whether DyskLink may use the pointer and keyboard. Choose Share or Allow in its window.".into(),
            ..Default::default()
        }),
        Route::NeedsPermission { refused, error, .. } => {
            let (title, body, label) = if *refused {
                let why = error.as_deref().map(|e| format!(" ({e})")).unwrap_or_default();
                (
                    "Control from phones isn't allowed".to_string(),
                    format!("The desktop didn't allow DyskLink to use the pointer and keyboard{why}, so the touchpad and keyboard on phones do nothing here."),
                    "Ask again",
                )
            } else {
                (
                    "Allow control from phones".to_string(),
                    "On Wayland the desktop asks once before a phone may move the pointer or type here. It also asks when a phone first uses the touchpad."
                        .to_string(),
                    "Allow now",
                )
            };
            hints.push(HintData { title, body, action_label: label.into(), action: ACTION_ALLOW_INPUT.into(), ..Default::default() });
        }
        Route::None(reason) if reason.contains("/dev/uinput") => {
            // Wayland without the portal: a udev rule and the input group make /dev/uinput writable.
            let command = if reason.contains("may not write") { UINPUT_RULE.to_string() } else { "sudo modprobe uinput".to_string() };
            hints.push(HintData { title: "Phones can't control this PC yet".into(), body: reason.clone(), command, ..Default::default() });
        }
        Route::None(reason) => {
            let desktop = host.desktop.to_lowercase();
            let portal = if desktop.contains("gnome") {
                Some("xdg-desktop-portal-gnome")
            } else if desktop.contains("kde") {
                Some("xdg-desktop-portal-kde")
            } else {
                None
            };
            let wayland = reason.contains("Wayland");
            let body = if wayland {
                format!("{reason} Install the portal for your desktop and log in again, or choose an X11 (Xorg) session on the login screen.")
            } else {
                reason.clone()
            };
            let command = if wayland { portal.and_then(|p| install_command(host.on_path, p)).unwrap_or_default() } else { String::new() };
            hints.push(HintData { title: "Phones can't control this PC".into(), body, command, ..Default::default() });
        }
    }
    if host.linux && !(host.on_path)("playerctl") {
        hints.push(HintData {
            title: "Media remote: install playerctl".into(),
            body: "With playerctl, play, pause, and skip reach any music or video player. Without it they go as media keys, which some players miss."
                .into(),
            command: install_command(host.on_path, "playerctl").unwrap_or_default(),
            ..Default::default()
        });
    }
    hints
}

/// Under "Let phones see this screen": why phones can't see this screen here, from the capture's [refusal].
pub fn screen_out(refusal: Option<&str>, on_path: &dyn Fn(&str) -> bool) -> Vec<HintData> {
    #[cfg(not(feature = "gui"))]
    let _ = on_path;
    let Some(why) = refusal else {
        return Vec::new();
    };
    let hint = if why.contains("Wayland") && why.contains("needs GStreamer") {
        // GStreamer reads the screen cast portal's stream; the packages differ by system.
        HintData {
            title: "Phones can't see this screen yet".into(),
            body: "On Wayland the screen comes from the desktop's screen sharing portal, and GStreamer with its PipeWire \
                   plugin turns that into pictures. Install them, then ask again from the phone. The desktop asks you once \
                   to allow sharing."
                .into(),
            #[cfg(feature = "gui")]
            command: crate::screenout::portal::install_command(on_path).unwrap_or_default(),
            ..Default::default()
        }
    } else {
        HintData {
            title: "Phones can't see this screen".into(),
            body: why.into(),
            ..Default::default()
        }
    };
    vec![hint]
}

/// Under "Let phones see this screen", on X11: the phone as a second display needs `xrandr` and `cvt`.
pub fn second_display(tools_missing: bool, on_path: &dyn Fn(&str) -> bool) -> Vec<HintData> {
    if !tools_missing {
        return Vec::new();
    }
    // dnf and zypper find a package by the program in it, whatever it's called in that version.
    let packages = if on_path("apt") {
        "x11-xserver-utils xcvt"
    } else if on_path("pacman") {
        "xorg-xrandr libxcvt"
    } else {
        "/usr/bin/xrandr /usr/bin/cvt"
    };
    vec![HintData {
        title: "A phone can't be a second display yet".into(),
        body: "On X11 that needs xrandr and cvt, and a graphics driver with a virtual output. Install them, then come back \
               to this window."
            .into(),
        command: install_command(on_path, packages).unwrap_or_default(),
        ..Default::default()
    }]
}

/// Under "Let phones hear this PC": Linux records what plays with `parec` or `pw-record`; neither installed is said
/// with the command that installs one.
pub fn sound_out(linux: bool, on_path: &dyn Fn(&str) -> bool) -> Vec<HintData> {
    if !linux || on_path("parec") || on_path("pw-record") {
        return Vec::new();
    }
    let package = if on_path("pacman") {
        "libpulse"
    } else {
        "pulseaudio-utils"
    };
    vec![HintData {
        title: "Phones can't hear this PC yet".into(),
        body: "Recording what plays here needs parec or pw-record, and neither is installed. Install pulseaudio-utils \
               (or pipewire, which has pw-record), then ask again from the phone."
            .into(),
        command: install_command(on_path, package).unwrap_or_default(),
        ..Default::default()
    }]
}

/// A Wayland session, where neither side of one mouse and keyboard with a Mac works.
pub fn wayland_session() -> bool {
    cfg!(target_os = "linux")
        && (std::env::var("XDG_SESSION_TYPE").is_ok_and(|t| t.eq_ignore_ascii_case("wayland"))
            || std::env::var_os("WAYLAND_DISPLAY").is_some())
}

/// One mouse and keyboard with a Mac, as the hints see it.
pub struct SharedHost {
    pub wayland: bool,
    /// "Let paired computers use their mouse and keyboard here".
    pub target_on: bool,
    /// Why input can't be posted here (no XTEST), when it can't.
    pub target_error: Option<String>,
    /// "Use this PC's mouse and keyboard on a Mac".
    pub source_on: bool,
    /// Why this PC's input can't be watched (no XInput 2), when it can't.
    pub source_error: Option<String>,
}

/// The hints under the two mouse and keyboard switches, while they're on.
pub fn shared_input(host: &SharedHost) -> Vec<HintData> {
    let mut hints = Vec::new();
    let x11 = " Choose an X11 (Xorg) session on the login screen to use it.";
    if host.target_on {
        if host.wayland {
            hints.push(HintData {
                title: "A Mac can't use this PC under Wayland".into(),
                body: format!("Wayland doesn't let DyskLink put a Mac's pointer and keys on this desktop.{x11}"),
                ..Default::default()
            });
        } else if let Some(error) = &host.target_error {
            hints.push(HintData {
                title: "A Mac can't use this PC".into(),
                body: error.clone(),
                ..Default::default()
            });
        }
    }
    if host.source_on {
        if host.wayland {
            hints.push(HintData {
                title: "Not on Wayland yet".into(),
                body: format!("On Wayland this needs the InputCapture portal and libei, not supported yet: Wayland doesn't let an app watch or hold the mouse and keyboard otherwise.{x11}"),
                ..Default::default()
            });
        } else if let Some(error) = &host.source_error {
            hints.push(HintData {
                title: "This PC's mouse and keyboard can't go to a Mac".into(),
                body: error.clone(),
                ..Default::default()
            });
        }
    }
    hints
}

/// Whether [name] is a program on the PATH, or in sbin, where firewall tools live but which isn't on every PATH.
pub fn on_path(name: &str) -> bool {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut dirs: Vec<_> = std::env::split_paths(&path).collect();
    if cfg!(unix) {
        dirs.push("/usr/sbin".into());
        dirs.push("/sbin".into());
    }
    let names: Vec<String> = if cfg!(windows) {
        vec![format!("{name}.exe"), format!("{name}.cmd")]
    } else {
        vec![name.to_string()]
    };
    dirs.iter()
        .any(|dir| names.iter().any(|n| Path::new(dir).join(n).is_file()))
}

/// From `Get-NetConnectionProfile`'s NetworkCategory lines: true when any connected network is Public.
pub fn any_public(output: &str) -> Option<bool> {
    let values: Vec<&str> = output
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if values.is_empty() {
        return None;
    }
    Some(values.iter().any(|v| v.eq_ignore_ascii_case("Public")))
}

/// Asks Windows whether a connected network is Public. Slow (PowerShell), so not on the window's thread.
pub fn public_network() -> Option<bool> {
    if !cfg!(windows) {
        return None;
    }
    let mut command = std::process::Command::new("powershell");
    command.args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        "(Get-NetConnectionProfile).NetworkCategory",
    ]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let output = command.output().ok()?;
    any_public(&String::from_utf8_lossy(&output.stdout))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_input_hints_show_only_when_they_apply() {
        let host = |wayland, target_on, source_on| SharedHost {
            wayland,
            target_on,
            target_error: None,
            source_on,
            source_error: None,
        };
        assert!(shared_input(&host(true, false, false)).is_empty());
        assert!(shared_input(&host(false, true, true)).is_empty());
        let both = shared_input(&host(true, true, true));
        assert_eq!(both.len(), 2);
        assert!(both[1]
            .body
            .starts_with("On Wayland this needs the InputCapture portal and libei"));
        let mut no_xi = host(false, false, true);
        no_xi.source_error = Some("No XInput 2".into());
        assert_eq!(shared_input(&no_xi)[0].body, "No XInput 2");
    }

    #[test]
    fn only_what_applies() {
        fn none(_: &str) -> bool {
            false
        }
        fn ufw(n: &str) -> bool {
            n == "ufw"
        }
        fn firewalld(n: &str) -> bool {
            n == "firewall-cmd"
        }
        let linux = |on_path: &dyn Fn(&str) -> bool| {
            connect(&Host {
                windows: false,
                on_path,
                public_network: None,
                port: 47821,
            })
        };
        assert!(linux(&none).is_empty());
        assert_eq!(
            linux(&ufw)[0].command,
            "sudo ufw allow 47821/tcp && sudo ufw allow 5353/udp"
        );
        assert!(linux(&firewalld)[0]
            .command
            .contains("--add-port=47821/tcp --add-service=mdns"));

        let windows = |public| {
            connect(&Host {
                windows: true,
                on_path: &none,
                public_network: public,
                port: 47821,
            })
        };
        assert_eq!(windows(None).len(), 1);
        assert_eq!(windows(Some(false)).len(), 1);
        let public = windows(Some(true));
        assert_eq!(public.len(), 2);
        assert_eq!(public[0].link, "ms-settings:network-status");
    }

    #[test]
    fn control_hints_only_where_they_apply() {
        fn all(_: &str) -> bool {
            true
        }
        fn apt(n: &str) -> bool {
            n == "apt"
        }
        let host = |linux, route, on_path: &'static dyn Fn(&str) -> bool| ControlHost {
            linux,
            route,
            on_path,
            desktop: "ubuntu:GNOME".into(),
        };
        assert!(control(&host(false, Route::Ready, &apt)).is_empty());
        assert!(control(&host(true, Route::Ready, &all)).is_empty());
        let media = control(&host(true, Route::Ready, &apt));
        assert_eq!(media[0].command, "sudo apt install playerctl");

        let ask = control(&host(
            true,
            Route::NeedsPermission {
                asking: false,
                refused: false,
                error: None,
            },
            &all,
        ));
        assert_eq!(
            (ask[0].action.as_str(), ask[0].action_label.as_str()),
            (ACTION_ALLOW_INPUT, "Allow now")
        );
        let refused = control(&host(
            true,
            Route::NeedsPermission {
                asking: false,
                refused: true,
                error: None,
            },
            &all,
        ));
        assert_eq!(refused[0].action_label, "Ask again");
        let asking = control(&host(
            true,
            Route::NeedsPermission {
                asking: true,
                refused: false,
                error: None,
            },
            &all,
        ));
        assert!(asking[0].action.is_empty());

        let missing = control(&host(
            true,
            Route::None(
                "This desktop doesn't offer the Remote Desktop portal, which Wayland needs.".into(),
            ),
            &apt,
        ));
        assert_eq!(
            missing[0].command,
            "sudo apt install xdg-desktop-portal-gnome"
        );
        assert!(missing[0].body.contains("X11 (Xorg)"));
    }

    #[test]
    fn sound_hint_only_when_both_tools_are_missing() {
        fn apt(n: &str) -> bool {
            n == "apt"
        }
        fn pacman(n: &str) -> bool {
            n == "pacman"
        }
        fn parec(n: &str) -> bool {
            n == "parec"
        }
        assert!(sound_out(false, &apt).is_empty());
        assert!(sound_out(true, &parec).is_empty());
        assert_eq!(
            sound_out(true, &apt)[0].command,
            "sudo apt install pulseaudio-utils"
        );
        assert_eq!(
            sound_out(true, &pacman)[0].command,
            "sudo pacman -S libpulse"
        );
        assert!(crate::soundout::missing(&apt)
            .ends_with("Install it on the PC: sudo apt install pulseaudio-utils"));
    }

    #[test]
    fn second_display_names_its_tools() {
        assert!(second_display(false, &|_| true).is_empty());
        let command = |tool: &'static str| second_display(true, &move |n: &str| n == tool)[0].command.clone();
        assert_eq!(command("apt"), "sudo apt install x11-xserver-utils xcvt");
        assert_eq!(command("pacman"), "sudo pacman -S xorg-xrandr libxcvt");
        assert_eq!(command("dnf"), "sudo dnf install /usr/bin/xrandr /usr/bin/cvt");
        assert_eq!(command("none"), "");
    }

    #[test]
    fn screen_hint_only_when_refused() {
        let apt = |n: &str| n == "apt";
        assert!(screen_out(None, &apt).is_empty());
        let wayland = screen_out(Some(crate::screenout::WAYLAND_REFUSAL), &apt);
        assert!(wayland[0].body.contains("PipeWire"));
        assert!(wayland[0]
            .command
            .starts_with("sudo apt install gstreamer1.0-tools"));
        assert_eq!(
            screen_out(Some(crate::screenout::NO_SCREEN), &apt)[0].body,
            crate::screenout::NO_SCREEN
        );
    }

    #[test]
    fn reads_network_categories() {
        assert_eq!(any_public("Private\r\nPublic\r\n"), Some(true));
        assert_eq!(any_public("DomainAuthenticated\nPrivate\n"), Some(false));
        assert_eq!(any_public("  \n"), None);
    }
}
