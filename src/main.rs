//! Sysglow (kurz: glow) – schlankes Desktop-Widget im Hacker-Stil:
//! Kopfzeile, Uhr, CPU, GPU, RAM, Platten, Netz, Energieplan und Ping-Zeilen. Jedes Element einzeln an/aus.
//! Schaltet beim Start eines Spiels auf Hoechstleistung und danach zurueck auf Ausbalanciert.
//! Konfiguration: sysglow.ini neben der exe, unter "Program Files" in %APPDATA%\Sysglow (wird bei Aenderung automatisch neu geladen).
//!
//! Liegt nur auf dem Desktop (unter allen Fenstern) und blendet sich bei Vollbild/Spielen aus.
//! Maus: ziehen = verschieben, Hover = Details (auf Graphen: Uhrzeit und Wert), Klick auf Datum = Kalender, Klick auf Ping = Graph an/aus,
//! Doppelklick = Befehl / Task-Manager / Laufwerk oeffnen, Rechtsklick oder Tray-Icon = Menue.
//!
//! Aufbau: config.rs (ini), stats.rs (Systemwerte), gpu.rs (Grafikkarte), ping.rs (ICMP), power.rs (Energieplan, Spiele), gfx.rs (Zeichnen),
//! app.rs (Zustand + Elemente), main.rs (Fenster, Menue, Tray).

#![windows_subsystem = "windows"]

mod app;
mod config;
mod cputemp;
mod gfx;
mod gpu;
mod installer;
mod kalender;
mod ping;
mod schieber;
mod power;
mod startmenue;
mod stats;
mod termine;
mod todo;
mod update;

use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::Relaxed};
use std::time::Duration;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK};
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::{ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use app::{with_app, App, Hit};
use config::{KNOWN_MODULES, THEMES};
use ping::WM_PING;

const FONT_NAME: &str = "Consolas";
const FONT_PT: f32 = 9.0;

const WM_TRAY: u32 = WM_APP + 2;
/// Vordergrund hat gewechselt: Sichtbarkeit sofort neu pruefen
const WM_SICHTBAR: u32 = WM_APP + 40;
const WM_MOUSELEAVE: u32 = 0x02A3;
const MENU_CONFIG: usize = 1;
const MENU_RELOAD: usize = 2;
const MENU_AUTOSTART: usize = 3;
const MENU_EXIT: usize = 4;
const MENU_TOGGLE: usize = 5;
const MENU_LOCK: usize = 6;
const MENU_RESETPOS: usize = 7;
const MENU_POWER_AUTO: usize = 8;
const MENU_STARTMENUE: usize = 9;
const MENU_CPUTEMP: usize = 10;
const MENU_VERSION: usize = 11;
const MENU_BG: usize = 12;
const MENU_UPDATE: usize = 13;
const MENU_UPDATE_AUTO: usize = 14;
const MENU_HINTERGRUND: usize = 15;
const MENU_COLOR: usize = 200; // + Index in THEMES
const MENU_MODULE: usize = 100; // + Index in KNOWN_MODULES
const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE: &str = "Sysglow";

static EXITING: AtomicBool = AtomicBool::new(false);
static TASKBAR_MSG: AtomicU32 = AtomicU32::new(0);
static TRAY_ICON: AtomicUsize = AtomicUsize::new(0);
static HAUPT: AtomicUsize = AtomicUsize::new(0);

/// Vordergrundwechsel, Minimieren, Wiederherstellen: ans Hauptfenster weiterreichen
unsafe extern "system" fn vordergrund(_: HWINEVENTHOOK, _: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) {
    PostMessageW(HAUPT.load(Relaxed) as HWND, WM_SICHTBAR, 0, 0);
}

/// Grundschrift fuer eine Skalierung (DPI x Zoom).
pub unsafe fn schrift(scale: f32) -> HFONT {
    CreateFontW(
        -((FONT_PT * scale * 96.0 / 72.0).round() as i32),
        0,
        0,
        0,
        400,
        0,
        0,
        0,
        DEFAULT_CHARSET as _,
        OUT_DEFAULT_PRECIS as _,
        CLIP_DEFAULT_PRECIS as _,
        CLEARTYPE_QUALITY as _,
        0,
        wide(FONT_NAME).as_ptr(),
    )
}

/// + und - (Haupttastatur und Ziffernblock) als Hotkeys, solange die Maus ueber dem Widget steht.
/// Das Widget nimmt nie den Fokus, deshalb gehen normale Tastenmeldungen nicht.
const ZOOM_TASTEN: [(i32, u16); 4] = [(1, VK_ADD), (2, VK_OEM_PLUS), (3, VK_SUBTRACT), (4, VK_OEM_MINUS)];

pub unsafe fn zoom_tasten(hwnd: HWND, an: bool) {
    for (id, vk) in ZOOM_TASTEN {
        if an {
            RegisterHotKey(hwnd, id, 0, vk as u32);
        } else {
            UnregisterHotKey(hwnd, id);
        }
    }
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

// ---------------------------------------------------------------- Tray / Autostart / Befehle
unsafe fn tray(hwnd: HWND, msg: u32) {
    let mut nid: NOTIFYICONDATAW = zeroed();
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    nid.uCallbackMessage = WM_TRAY;
    nid.hIcon = TRAY_ICON.load(Relaxed) as HICON;
    for (d, c) in nid.szTip.iter_mut().zip("Sysglow".encode_utf16()) {
        *d = c;
    }
    Shell_NotifyIconW(msg, &nid);
}

fn autostart_enabled() -> bool {
    unsafe { RegGetValueW(HKEY_CURRENT_USER, wide(RUN_KEY).as_ptr(), wide(RUN_VALUE).as_ptr(), RRF_RT_REG_SZ, null_mut(), null_mut(), null_mut()) == ERROR_SUCCESS }
}

fn set_autostart(on: bool) {
    unsafe {
        if on {
            let exe = std::env::current_exe().unwrap_or_default();
            let v = wide(&format!("\"{}\"", exe.display()));
            RegSetKeyValueW(HKEY_CURRENT_USER, wide(RUN_KEY).as_ptr(), wide(RUN_VALUE).as_ptr(), REG_SZ, v.as_ptr() as *const c_void, (v.len() * 2) as u32);
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, wide(RUN_KEY).as_ptr(), wide(RUN_VALUE).as_ptr());
        }
    }
}

fn shell_open(cmd: &str) {
    let cmd = cmd.trim();
    if cmd.is_empty() {
        return;
    }
    let (file, args) = if let Some(rest) = cmd.strip_prefix('"') {
        rest.split_once('"').map_or((rest, ""), |(f, a)| (f, a.trim()))
    } else {
        cmd.split_once(' ').map_or((cmd, ""), |(f, a)| (f, a.trim()))
    };
    let (f, a) = (wide(file), wide(args));
    unsafe {
        ShellExecuteW(null_mut(), wide("open").as_ptr(), f.as_ptr(), if args.is_empty() { null() } else { a.as_ptr() }, null(), SW_SHOWNORMAL);
    }
}

// ---------------------------------------------------------------- Menue
unsafe fn show_menu(hwnd: HWND) {
    let Some((hidden, locked, modules, power_auto, color, gpu_da, temp_an, temp_fehler, version)) = with_app(|a| {
        let s = &a.settings;
        (a.user_hidden, s.locked, s.modules.clone(), s.power_auto, s.color.clone(), a.gpu.is_some(), a.cputemp.aktiv(), a.cputemp.fehler(), s.version_zeigen)
    })
    else {
        return;
    };
    let update_auto = with_app(|a| a.settings.update_auto).unwrap_or(true);
    let hintergrund = with_app(|a| a.settings.immer_hintergrund).unwrap_or(false);
    let update = update::zustand();
    let auto = autostart_enabled();
    let im_startmenue = startmenue::vorhanden("Sysglow");
    let check = |b: bool| if b { MF_CHECKED } else { 0 };
    let sub = CreatePopupMenu();
    for (i, m) in KNOWN_MODULES.iter().enumerate() {
        let label = match *m {
            "kopf" => "Kopfzeile",
            "uhr" => "Datum und Uhrzeit",
            "energie" => "Energieplan",
            "cpu" => "CPU",
            "gpu" if !gpu_da => "GPU (nicht erkannt)",
            "gpu" => "GPU",
            "ram" => "RAM",
            "platten" => "Platten",
            "netz" => "Netz",
            "todo" => "Todo-Liste",
            _ => "Ping",
        };
        let grau = if *m == "gpu" && !gpu_da { MF_GRAYED } else { 0 };
        AppendMenuW(sub, MF_STRING | grau | check(modules.iter().any(|x| x == m)), MENU_MODULE + i, wide(label).as_ptr());
    }
    AppendMenuW(sub, MF_SEPARATOR, 0, null());
    AppendMenuW(sub, MF_STRING | check(version), MENU_VERSION, wide("Version").as_ptr());
    let colors = CreatePopupMenu();
    for (i, t) in THEMES.iter().enumerate() {
        let mut label = t.0.replace("ue", "ü").replace("ss", "ß");
        label[..1].make_ascii_uppercase();
        AppendMenuW(colors, MF_STRING | check(color == t.0), MENU_COLOR + i, wide(&label).as_ptr());
    }
    let menu = CreatePopupMenu();
    AppendMenuW(menu, MF_STRING, MENU_TOGGLE, wide(if hidden { "Einblenden" } else { "Ausblenden" }).as_ptr());
    AppendMenuW(menu, MF_POPUP, sub as usize, wide("Elemente").as_ptr());
    AppendMenuW(menu, MF_POPUP, colors as usize, wide("Farbe").as_ptr());
    AppendMenuW(menu, MF_STRING, MENU_BG, wide("Hintergrund …").as_ptr());
    AppendMenuW(menu, MF_STRING | check(power_auto), MENU_POWER_AUTO, wide("Energieplan bei Spielen umschalten").as_ptr());
    // Kommt keine Temperatur, steht der Grund direkt im Menue statt nur "–" im Widget
    let temp_text = temp_fehler.map_or("CPU-Temperatur lesen (einmal Admin)", |f| f.text());
    AppendMenuW(menu, MF_STRING | check(temp_an), MENU_CPUTEMP, wide(temp_text).as_ptr());
    AppendMenuW(menu, MF_STRING | check(hintergrund), MENU_HINTERGRUND, wide("Immer im Hintergrund").as_ptr());
    AppendMenuW(menu, MF_STRING | check(locked), MENU_LOCK, wide("Position sperren").as_ptr());
    AppendMenuW(menu, MF_STRING, MENU_RESETPOS, wide("Position zurücksetzen").as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, null());
    AppendMenuW(menu, MF_STRING, MENU_CONFIG, wide("Konfiguration bearbeiten").as_ptr());
    AppendMenuW(menu, MF_STRING, MENU_RELOAD, wide("Neu laden").as_ptr());
    AppendMenuW(menu, MF_STRING | check(auto), MENU_AUTOSTART, wide("Mit Windows starten").as_ptr());
    AppendMenuW(menu, MF_STRING | check(im_startmenue), MENU_STARTMENUE, wide("Im Startmenü anzeigen").as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, null());
    let update_text = match &update {
        update::Zustand::Bereit(v) => format!("Update auf v{v} installieren"),
        update::Zustand::NurSeite(v) => format!("Update v{v} herunterladen …"),
        _ => "Nach Update suchen".to_string(),
    };
    AppendMenuW(menu, MF_STRING, MENU_UPDATE, wide(&update_text).as_ptr());
    AppendMenuW(menu, MF_STRING | check(update_auto), MENU_UPDATE_AUTO, wide("Autoupdate").as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, null());
    AppendMenuW(menu, MF_STRING, MENU_EXIT, wide("Beenden").as_ptr());
    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd, null()) as usize;
    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(menu); // zerstoert die Untermenues mit
    match cmd {
        MENU_TOGGLE => {
            with_app(|a| a.set_user_hidden(!hidden));
        }
        MENU_LOCK => {
            with_app(|a| {
                a.settings.locked = !locked;
                a.set_key("gesperrt", if locked { "0" } else { "1" });
            });
        }
        MENU_HINTERGRUND => {
            with_app(|a| {
                a.settings.immer_hintergrund = !hintergrund;
                a.set_key("immer_hintergrund", if hintergrund { "0" } else { "1" });
                a.update_visibility();
                if !hintergrund {
                    a.z_setzen(false); // sofort nach ganz unten, auch wenn es gerade ueber einem Vollbild lag
                }
            });
        }
        MENU_RESETPOS => {
            with_app(|a| {
                a.settings.pos = None;
                a.set_key("pos_x", "");
                a.set_key("pos_y", "");
                a.render();
            });
        }
        MENU_CONFIG => {
            if let Some(p) = with_app(|a| a.cfg_path.clone()) {
                let p = wide(&p.to_string_lossy());
                ShellExecuteW(null_mut(), wide("open").as_ptr(), p.as_ptr(), null(), null(), SW_SHOWNORMAL);
            }
        }
        MENU_RELOAD => {
            with_app(|a| {
                a.load_config();
                a.render();
            });
        }
        MENU_AUTOSTART => set_autostart(!auto),
        MENU_STARTMENUE => startmenue::setzen("Sysglow", !im_startmenue),
        MENU_CPUTEMP if temp_fehler == Some(cputemp::Fehler::KeinPawnIo) => {
            // Ohne PawnIO-Treiber bringt die Admin-Abfrage nichts: Downloadseite oeffnen
            ShellExecuteW(null_mut(), wide("open").as_ptr(), wide("https://pawnio.eu/").as_ptr(), null(), null(), SW_SHOWNORMAL);
        }
        MENU_CPUTEMP => {
            // eigener Thread: die Admin-Abfrage soll die Anzeige nicht anhalten
            std::thread::spawn(move || cputemp::einrichten(!temp_an));
        }
        MENU_POWER_AUTO => {
            with_app(|a| a.set_power_auto(!power_auto));
        }
        MENU_EXIT => {
            EXITING.store(true, Relaxed);
            DestroyWindow(hwnd);
        }
        MENU_VERSION => {
            with_app(|a| a.toggle_version());
        }
        MENU_BG => schieber::oeffnen(),
        MENU_UPDATE => match update {
            update::Zustand::Bereit(_) => update_installieren(hwnd, true),
            update::Zustand::NurSeite(_) => shell_open(update::SEITE),
            _ => update::jetzt_pruefen(),
        },
        MENU_UPDATE_AUTO => {
            with_app(|a| {
                a.settings.update_auto = !update_auto;
                a.set_key("update_auto", if update_auto { "0" } else { "1" });
            });
        }
        c if (MENU_COLOR..MENU_COLOR + THEMES.len()).contains(&c) => {
            with_app(|a| a.set_color(THEMES[c - MENU_COLOR].0));
        }
        c if (MENU_MODULE..MENU_MODULE + KNOWN_MODULES.len()).contains(&c) => {
            with_app(|a| a.toggle_module(KNOWN_MODULES[c - MENU_MODULE]));
        }
        _ => {}
    }
}

// ---------------------------------------------------------------- Update
/// Tauscht die exe (siehe update.rs) und beendet dieses Widget; die neue exe startet von selbst.
/// `melden`: Fehler als Meldung zeigen (bei Klick); beim automatischen Update still bleiben.
pub unsafe fn update_installieren(hwnd: HWND, melden: bool) {
    match update::installieren() {
        Ok(()) => {
            EXITING.store(true, Relaxed);
            DestroyWindow(hwnd);
        }
        Err(e) => {
            *update::ZUSTAND.lock().unwrap() = update::Zustand::Fehler(e.clone());
            if melden {
                meldung(hwnd, &format!("Update fehlgeschlagen: {e}"), MB_OK | MB_ICONWARNING);
            }
        }
    }
}

unsafe fn meldung(hwnd: HWND, text: &str, art: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    MessageBoxW(hwnd, wide(text).as_ptr(), wide("Sysglow").as_ptr(), art | MB_SETFOREGROUND)
}

/// Ergebnis einer Pruefung: Zeitpunkt merken; bei Klick auf "Nach Update suchen" Bescheid geben.
unsafe fn update_ergebnis(hwnd: HWND, manuell: bool, ok: bool) {
    if ok {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        with_app(|a| {
            a.settings.update_geprueft = t;
            a.set_key("update_geprueft", &t.to_string());
        });
    }
    if !manuell {
        return; // automatisch: tick() installiert, sobald niemand stoert; sonst steht es im Menue
    }
    match update::zustand() {
        update::Zustand::Aktuell => {
            meldung(hwnd, concat!("Sysglow v", env!("CARGO_PKG_VERSION"), " ist aktuell."), MB_OK | MB_ICONINFORMATION);
        }
        update::Zustand::Fehler(e) => {
            meldung(hwnd, &format!("Update-Prüfung fehlgeschlagen: {e}"), MB_OK | MB_ICONWARNING);
        }
        update::Zustand::Bereit(v) => {
            if meldung(hwnd, &format!("Sysglow v{v} ist da. Jetzt installieren?"), MB_YESNO | MB_ICONQUESTION) == IDYES {
                update_installieren(hwnd, true);
            }
        }
        update::Zustand::NurSeite(v) => {
            let text = format!("Sysglow v{v} ist da, kann sich in diesem Ordner aber nicht selbst ersetzen. Downloadseite öffnen?");
            if meldung(hwnd, &text, MB_YESNO | MB_ICONQUESTION) == IDYES {
                shell_open(update::SEITE);
            }
        }
        update::Zustand::Unbekannt => {}
    }
}

// ---------------------------------------------------------------- Fenster
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let mouse_y = (lp >> 16) as i16 as i32;
    let mouse_x = lp as i16 as i32;
    match msg {
        WM_TIMER => {
            with_app(|a| a.tick());
            0
        }
        WM_PING => {
            with_app(|a| a.on_ping());
            0
        }
        update::WM_UPDATE_INSTALLIEREN => {
            update_installieren(hwnd, false);
            0
        }
        update::WM_UPDATE => {
            update_ergebnis(hwnd, wp == 1, lp == 1);
            0
        }
        WM_DISPLAYCHANGE => {
            with_app(|a| a.render());
            0
        }
        WM_SICHTBAR => {
            with_app(|a| a.update_visibility());
            0
        }
        // Immer ganz unten bleiben (ueber dem Desktop, unter allen anderen Fenstern),
        // ausser Sysglow liegt gerade voruebergehend ueber einem Vollbild-Fenster
        WM_WINDOWPOSCHANGING if app::OBEN.load(Relaxed) => 0,
        WM_WINDOWPOSCHANGING => {
            let p = &mut *(lp as *mut WINDOWPOS);
            p.hwndInsertAfter = HWND_BOTTOM;
            p.flags &= !SWP_NOZORDER;
            0
        }
        WM_LBUTTONDOWN => {
            with_app(|a| {
                if a.settings.locked {
                    return;
                }
                let (mut cur, mut rc) = (POINT { x: 0, y: 0 }, zeroed::<RECT>());
                GetCursorPos(&mut cur);
                GetWindowRect(hwnd, &mut rc);
                a.drag = Some((cur, POINT { x: rc.left, y: rc.top }));
                a.dragging = false;
                SetCapture(hwnd);
            });
            0
        }
        WM_MOUSEMOVE => {
            with_app(|a| {
                if let Some((c0, w0)) = a.drag {
                    let mut cur = POINT { x: 0, y: 0 };
                    GetCursorPos(&mut cur);
                    let (dx, dy) = (cur.x - c0.x, cur.y - c0.y);
                    if !a.dragging && dx.abs().max(dy.abs()) > a.px(4.0) {
                        a.dragging = true;
                    }
                    if a.dragging {
                        let p = (w0.x + dx, w0.y + dy);
                        a.settings.pos = Some(p);
                        SetWindowPos(hwnd, null_mut(), p.0, p.1, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                        return;
                    }
                }
                if !a.tracking {
                    let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                    TrackMouseEvent(&mut t);
                    a.tracking = true;
                    zoom_tasten(hwnd, true);
                }
                a.mouse_at(Some((mouse_x, mouse_y)));
            });
            0
        }
        WM_MOUSELEAVE => {
            zoom_tasten(hwnd, false);
            with_app(|a| {
                a.tracking = false;
                a.mouse_at(None);
            });
            PostMessageW(hwnd, WM_SICHTBAR, 0, 0);
            0
        }
        WM_LBUTTONUP => {
            let editor = with_app(|a| {
                let dragged = a.drag.take().is_some() && a.dragging;
                a.dragging = false;
                ReleaseCapture();
                if dragged {
                    a.render(); // klemmt die Position in den sichtbaren Bereich
                    let mut rc = zeroed::<RECT>();
                    GetWindowRect(hwnd, &mut rc);
                    a.settings.pos = Some((rc.left, rc.top));
                    a.set_key("pos_x", &rc.left.to_string());
                    a.set_key("pos_y", &rc.top.to_string());
                } else if a.ignore_up {
                    a.ignore_up = false;
                } else {
                    match a.hit_at(mouse_x, mouse_y) {
                        Some(Hit::Todo(i)) => return a.todo_klick(i, mouse_x),
                        Some(Hit::Ping(i)) => a.toggle_graph(i),
                        Some(Hit::Power(false)) => a.cycle_plan(1),
                        Some(Hit::Power(true)) => a.set_power_auto(!a.settings.power_auto),
                        Some(Hit::Uhr) => {
                            let mut rc = zeroed::<RECT>();
                            GetWindowRect(hwnd, &mut rc);
                            let st = &a.settings;
                            kalender::umschalten(rc, a.font, a.scale, st);
                        }
                        _ => {}
                    }
                }
                None
            })
            .flatten();
            // Editor erst hier: er ruft beim Schliessen selbst with_app auf
            if let Some((r, datei, scale, fg, dim)) = editor {
                todo::bearbeiten(r, datei, scale, fg, dim);
            }
            0
        }
        WM_CAPTURECHANGED => {
            with_app(|a| {
                a.drag = None;
                a.dragging = false;
            });
            0
        }
        WM_LBUTTONDBLCLK => {
            let cmd = with_app(|a| {
                let c = match a.hit_at(mouse_x, mouse_y)? {
                    Hit::Uhr => {
                        a.ignore_up = true; // zweiter Klick soll den Kalender nicht gleich wieder schliessen
                        return None;
                    }
                    Hit::Ping(i) => {
                        let sc = a.hosts[i].cfg.shortcut.clone();
                        if sc.is_empty() {
                            return None;
                        }
                        a.toggle_graph(i); // ersten Klick des Doppelklicks rueckgaengig machen
                        sc
                    }
                    Hit::Disk(i) => format!("explorer.exe {}", a.stats.disks.get(i)?.root),
                    Hit::Cpu | Hit::Gpu | Hit::Ram | Hit::Net => "taskmgr.exe".to_string(),
                    // Doppelklick aufs Kaestchen soll nur einmal abhaken
                    Hit::Todo(_) => {
                        a.ignore_up = true;
                        return None;
                    }
                    // ersten Klick des Doppelklicks rueckgaengig machen
                    Hit::Power(rechts) => {
                        if rechts {
                            a.set_power_auto(!a.settings.power_auto);
                        } else {
                            a.cycle_plan(-1);
                        }
                        "control.exe powercfg.cpl".to_string()
                    }
                };
                a.ignore_up = true;
                Some(c)
            })
            .flatten();
            if let Some(c) = cmd {
                shell_open(&c);
            }
            0
        }
        WM_RBUTTONUP => {
            show_menu(hwnd);
            0
        }
        WM_TRAY => {
            match (lp as u32) & 0xFFFF {
                WM_RBUTTONUP | WM_CONTEXTMENU => show_menu(hwnd),
                WM_LBUTTONUP => {
                    with_app(|a| a.set_user_hidden(!a.user_hidden));
                }
                _ => {}
            }
            0
        }
        WM_HOTKEY => {
            let groesser = wp == 1 || wp == 2;
            with_app(|a| a.zoom_schritt(groesser));
            0
        }
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_QUERYENDSESSION => {
            EXITING.store(true, Relaxed);
            1
        }
        WM_DESTROY => {
            tray(hwnd, NIM_DELETE);
            with_app(|a| a.hosts.iter().for_each(|h| h.stop()));
            // Fenster gehoert dem Desktop: startet Explorer neu, wird es mit zerstoert -> selbst neu starten
            if !EXITING.load(Relaxed) {
                if let Ok(exe) = std::env::current_exe() {
                    let _ = std::process::Command::new(exe).arg("--restart").spawn();
                }
            }
            PostQuitMessage(0);
            0
        }
        _ if msg != 0 && msg == TASKBAR_MSG.load(Relaxed) => {
            tray(hwnd, NIM_ADD); // Explorer neu gestartet -> Tray-Icon neu anlegen
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn main() {
    // Erhoehte Teile fuer die CPU-Temperatur: laufen ohne Fenster und beenden sich mit einem Exit-Code
    match std::env::args().nth(1).as_deref() {
        Some("--temp") => std::process::exit(cputemp::dienst()),
        Some("--temp-einrichten") => std::process::exit(cputemp::aufgabe_anlegen()),
        Some("--temp-entfernen") => std::process::exit(cputemp::aufgabe_entfernen()),
        _ => {}
    }
    unsafe {
        if std::env::args().any(|a| a == "--restart") {
            std::thread::sleep(Duration::from_secs(3)); // Explorer Zeit zum Starten geben
        }
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_SYSTEM_AWARE);
        let scale = GetDpiForSystem() as f32 / 96.0;
        if std::env::args().nth(1).as_deref() == Some("--changelog") {
            installer::changelog(scale, &std::env::args().nth(2).unwrap_or_default());
            return;
        }
        if installer::soll_fenster() && !installer::zeigen(scale) {
            return;
        }
        // nur eine Instanz; nach einem Update kurz warten, bis die alte sich beendet hat
        let warten = std::env::args().any(|a| a == "--nach-update");
        for versuch in 0..40 {
            let h = CreateMutexW(null(), 0, wide("Local\\Sysglow.SingleInstance").as_ptr());
            if GetLastError() != ERROR_ALREADY_EXISTS {
                break;
            }
            CloseHandle(h);
            if !warten || versuch == 39 {
                return;
            }
            std::thread::sleep(Duration::from_millis(250));
        }

        let inst = GetModuleHandleW(null());
        let class = wide("SysglowWnd");
        let wc = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: inst,
            hIcon: null_mut(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: class.as_ptr(),
        };
        RegisterClassW(&wc);
        // Besitzer = Desktop (Progman): so bleibt das Fenster ueber dem Hintergrund, auch bei "ganz unten"
        let progman = FindWindowW(wide("Progman").as_ptr(), null());
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class.as_ptr(),
            wide("Sysglow").as_ptr(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            progman,
            null_mut(),
            inst,
            null(),
        );

        let font = schrift(scale);

        let cfg_path = config::ini_pfad();
        let neue_ini = !cfg_path.exists();
        let mut app = App::new(hwnd, scale, font, cfg_path);
        app.load_config(); // startet auch den Mess-Timer
        app.changelog_pruefen(neue_ini);
        app.stats.sample(None);
        app.update_visibility();
        let geprueft = app.settings.update_geprueft;
        app::install(app);
        update::starten(hwnd as usize, geprueft);
        HAUPT.store(hwnd as usize, Relaxed);
        SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, null_mut(), Some(vordergrund), 0, 0, WINEVENT_OUTOFCONTEXT);
        SetWinEventHook(EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND, null_mut(), Some(vordergrund), 0, 0, WINEVENT_OUTOFCONTEXT);

        TRAY_ICON.store(gfx::make_icon(GetSystemMetrics(SM_CXSMICON)) as usize, Relaxed);
        TASKBAR_MSG.store(RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()), Relaxed);
        tray(hwnd, NIM_ADD);

        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
