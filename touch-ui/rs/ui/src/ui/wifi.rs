//! Wi-Fi: the hotspot, its switches, the connected devices and DHCP.
//! The list and the values are drawn by refresh_wifi (cellular.rs, as in C).
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0

use super::cellular::{nz, toggle_row_k, WIFI_CLI_H, WIFI_MAX_CLI};
use super::network::NH_WIFI;
use super::{Ui, VIEW_H};
use crate::kit::{self, CARD_W, MARGIN, PAD, ROW_H, W};
use crate::lang::{n_, tr};
use crate::lv::{self, sys, Obj};
use crate::theme::{t, uf};

const WSW_MASTER: usize = 0;
const WSW_24: usize = 1;
const WSW_5: usize = 2;
const WSW_PSM: usize = 3;
const WSW_NFC: usize = 4;

#[derive(Default, Clone)]
pub struct Wifi {
    /// a single-band radio mode is up (set by refresh_wifi): the second band switch is not used
    pub single: bool,
    pub scroll: Obj,
    pub ssid: Obj,
    pub pass: Obj,
    pub enc: Obj,
    pub state: Obj,
    /// 5 GHz's channel and width, and the channel guard's word (core `wifi_dfs`)
    pub ch5: Obj,
    /// the channel row's name (「5G 信道」 / 「6G 信道」…) and the two band switches' names
    pub ch_key: Obj,
    pub sw_name: [Obj; 5],
    pub sw: [Obj; 5],
    pub sw_st: [Obj; 5],
    pub cli_sec: Obj,
    pub cli_n: Obj,
    pub cli_card: Obj,
    pub cli_empty: Obj,
    pub cli: [Obj; WIFI_MAX_CLI],
    pub cli_sep: [Obj; WIFI_MAX_CLI],
    pub cli_name: [Obj; WIFI_MAX_CLI],
    pub cli_mac: [Obj; WIFI_MAX_CLI],
    pub cli_ip: [Obj; WIFI_MAX_CLI],
    /// 「协商 ↓1201 ↑864 Mbps · Wi-Fi 6 · -60 dBm」, each 「读不到」 when iw didn't say
    pub cli_link: [Obj; WIFI_MAX_CLI],
    /// 连上以来的总流量 (netinfo)
    pub cli_tot: [Obj; WIFI_MAX_CLI],
    /// 「Apple · 手机 · 随机地址」 (lanid), its own line so the totals are never cut off
    pub cli_desc: [Obj; WIFI_MAX_CLI],
    pub dhcp_sec: Obj,
    pub dhcp_card: Obj,
    pub gw: Obj,
    pub pool: Obj,
    pub lease: Obj,
}

/// The band a radio is on, from the core's `wifi` block; "" or anything unknown (an older core)
/// reads as the stock layout: the first radio 2.4 GHz, the second 5 GHz.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Band {
    G2,
    G5,
    G6,
}

impl Band {
    pub fn parse(id: &str, stock: Band) -> Band {
        match id {
            "2g" => Band::G2,
            "5g" => Band::G5,
            "6g" => Band::G6,
            _ => stock,
        }
    }

    /// The name of this band's on/off switch.
    pub fn switch_name(self) -> &'static str {
        match self {
            Band::G2 => tr("2.4G 频段"),
            Band::G5 => tr("5G 频段"),
            Band::G6 => tr("6G 频段"),
        }
    }

    /// The name of this band's channel row.
    pub fn channel_name(self) -> &'static str {
        match self {
            Band::G2 => tr("2.4G 信道"),
            Band::G5 => tr("5G 信道"),
            Band::G6 => tr("6G 信道"),
        }
    }
}

/// What the Wi-Fi page shows for the radio layout.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Radios {
    pub band1: Band,
    pub band2: Band,
    /// a single-band mode (`2g`/`5g`/`6g`): only the first radio serves, the second AP is idle
    pub single: bool,
}

impl Radios {
    pub fn of(d: &ui_model::core_snapshot_t) -> Radios {
        Radios {
            band1: Band::parse(&d.wifi_band1, Band::G2),
            band2: Band::parse(&d.wifi_band2, Band::G5),
            single: matches!(d.wifi_mode.as_str(), "2g" | "5g" | "6g"),
        }
    }

    /// The radio the channel row is about: the second one, the only one in a single-band mode
    /// being the first.
    pub fn channel_slot(self) -> usize {
        if self.single { 1 } else { 2 }
    }

    pub fn channel_band(self) -> Band {
        if self.channel_slot() == 1 { self.band1 } else { self.band2 }
    }
}

/// 「自动 · 320 MHz」 / 「37 · 320 MHz」: uci's channel ("0" / "auto" / "" = automatic) and htmode
/// (「EHT320」: the width is its trailing digits).
pub fn channel_text(channel: &str, htmode: &str) -> String {
    let ch = if matches!(channel, "" | "0" | "auto") { tr("自动").to_string() } else { channel.to_string() };
    let digits: String = htmode.chars().rev().take_while(char::is_ascii_digit).collect::<Vec<_>>().into_iter().rev().collect();
    if digits.is_empty() { ch } else { format!("{ch} · {digits} MHz") }
}

unsafe extern "C" fn wifi_sw_cb(e: *mut sys::lv_event_t) {
    // SAFETY: LVGL's event
    let (id, sw) = unsafe { (lv::event_user(e), lv::event_target(e)) };
    super::with(|u| u.wifi_sw(id, sw.has_state(lv::LV_STATE_CHECKED)));
}

impl Ui {
    fn wifi_sw(&mut self, id: usize, on: bool) {
        let now = lv::tick_get();
        match id {
            WSW_MASTER | WSW_24 | WSW_5 => {
                // the same lasting switch as the web page (E4): the main AP interfaces' uci
                // `disabled`, written and reloaded by core (wifi.apply)
                let single = self.wifi.single;
                let w24 = if id == WSW_5 { self.aux.w24 == 1 } else { on };
                // a single-band mode serves from the first radio only: the second AP is idle and
                // is left as it is (turning it on would break the mode)
                let w5 = if single {
                    false
                } else if id == WSW_24 {
                    self.aux.w5 == 1
                } else {
                    on
                };
                self.aux.w24 = w24 as i32;
                self.aux.hold_w24 = nz(now);
                if !single {
                    self.aux.w5 = w5 as i32;
                    self.aux.hold_w5 = nz(now);
                }
                // both off: the guests too — one left on alone is a layout the firmware cannot run,
                // and the core refuses it (luyaz_wifi::layout); best_effort: a guest section may be
                // missing. 2.4 GHz off with 5 GHz on is refused by the core; the switch comes back.
                let guests = if !w24 && !w5 {
                    ",\"wireless.guest_2g.disabled\":\"1\",\"wireless.guest_5g.disabled\":\"1\""
                } else {
                    ""
                };
                let second = if single { String::new() } else { format!(",\"wireless.main_5g.disabled\":\"{}\"", !w5 as i32) };
                let params = format!(
                    "{{\"set\":{{\"wireless.main_2g.disabled\":\"{}\"{second}{guests}}},\"reload\":true,\"best_effort\":{}}}",
                    !w24 as i32, !w24 && !w5
                );
                // the emergency script calls this write wifi.radio
                self.data_control("wifi.apply", &params, Some(&format!("ap_2g={} ap_5g={}", w24 as i32, w5 as i32)));
            }
            WSW_PSM => {
                // through core (E4): the hotplug script keeps it across an ifup
                self.aux.psm = on as i32;
                self.data_control("wifi.power_save", &format!("{{\"enabled\":{}}}", on as i32), None);
            }
            WSW_NFC => {
                let fb = format!("enabled={} flag=2", on as i32);
                self.data_control("nfc.set", &format!("{{\"enabled\":{},\"flag\":2}}", on as i32), Some(&fb));
            }
            _ => {}
        }
    }

    #[allow(clippy::needless_range_loop)]
    pub(super) fn build_wifi(&mut self, tile: Obj) {
        // the band switches' names are set from the radios' bands (refresh_wifi); these are the stock ones
        const SW_NAME: [&str; 5] = [n_("WiFi 总开关"), n_("2.4G 频段"), n_("5G 频段"), n_("节能模式"), n_("NFC 碰一碰")];
        let th = t();
        let f = uf();
        let mut y = 4;
        let sc = kit::scroll(tile, 0, VIEW_H, 1000);
        let w = &mut self.wifi;
        w.scroll = sc;

        kit::section(sc, y, tr("热点"));
        y += 20;
        let ap = kit::card(sc, MARGIN, y, CARD_W, 5 * ROW_H);
        w.ssid = kit::label_w(ap, f.cj17b, th.t1, PAD, 10, 200, false, "");
        w.state = kit::label_r(ap, f.cj13, th.ok_t, CARD_W - PAD, 12, "");
        w.enc = kit::row(ap, ROW_H, tr("加密"), false);
        w.pass = kit::row(ap, 2 * ROW_H, tr("密码"), false);
        (w.ch5, w.ch_key) = kit::row_k(ap, 3 * ROW_H, tr("5G 信道"), false);
        self.rm.entry = kit::row_nav(ap, 4 * ROW_H, tr("射频模式"), false, Some(super::radio::rm_entry_cb), 0);
        y += 5 * ROW_H + 10;

        kit::section(sc, y, tr("开关"));
        y += 20;
        let sws = kit::card(sc, MARGIN, y, CARD_W, 5 * ROW_H);
        for i in 0..5 {
            (w.sw[i], w.sw_name[i]) = toggle_row_k(sws, i as i32 * ROW_H, tr(SW_NAME[i]), i == 0, &mut w.sw_st[i], Some(wifi_sw_cb), i);
        }
        y += 5 * ROW_H + 10;

        w.cli_sec = kit::section(sc, y, tr("已连接设备"));
        w.cli_n = kit::label_r(sc, f.cj12, th.t3, W - MARGIN - 6, y, "");
        y += 20;
        let cc = kit::card(sc, MARGIN, y, CARD_W, WIFI_MAX_CLI as i32 * WIFI_CLI_H);
        w.cli_card = cc;
        w.cli_empty = kit::label(cc, f.cj14, th.t3, PAD, 11, tr("还没有设备连上"));
        for i in 0..WIFI_MAX_CLI {
            let ry = i as i32 * WIFI_CLI_H;
            let r = kit::bx(cc, 0, ry, CARD_W, WIFI_CLI_H, th.card, 0);
            r.set_style_bg_opa(lv::OPA_TRANSP, 0);
            w.cli_sep[i] = if i > 0 { kit::sep(r, 0) } else { Obj::NULL };
            w.cli_name[i] = kit::label_w(r, f.cj14, th.t1, PAD, 8, 160, false, "");
            w.cli_mac[i] = kit::label_w(r, f.cj12, th.t3, PAD, 29, CARD_W - 2 * PAD, false, "");
            w.cli_ip[i] = kit::label_r(r, f.n15, th.t1, CARD_W - PAD, 7, "");
            w.cli_link[i] = kit::label_w(r, f.cj12, th.t3, PAD, 47, CARD_W - 2 * PAD, false, "");
            w.cli_tot[i] = kit::label_w(r, f.cj12, th.t3, PAD, 47, CARD_W - 2 * PAD, false, "");
            w.cli_desc[i] = kit::label_w(r, f.cj12, th.t3, PAD, 65, CARD_W - 2 * PAD, false, "");
            kit::show(r, false);
            w.cli[i] = r;
        }
        y += WIFI_MAX_CLI as i32 * WIFI_CLI_H + 10;

        w.dhcp_sec = kit::section(sc, y, "DHCP");
        y += 20;
        let dc = kit::card(sc, MARGIN, y, CARD_W, 3 * ROW_H);
        w.dhcp_card = dc;
        w.gw = kit::row(dc, 0, tr("网关"), true);
        w.pool = kit::row(dc, ROW_H, tr("地址池"), false);
        w.lease = kit::row(dc, 2 * ROW_H, tr("租期"), false);
        self.net.nh_scroll[NH_WIFI] = sc;
        // the page ends here (net_reflow sets the scroll range from it)
        self.net.nh_base[NH_WIFI] = y + 3 * ROW_H + 10;
        sc.scroll_to_y(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ui_model::core_snapshot_t;

    fn snap(b1: &str, b2: &str, mode: &str) -> core_snapshot_t {
        core_snapshot_t { wifi_band1: b1.into(), wifi_band2: b2.into(), wifi_mode: mode.into(), ..Default::default() }
    }

    #[test]
    fn names_follow_the_band_of_each_radio() {
        let r = Radios::of(&snap("2g", "6g", "2g_6g"));
        assert_eq!((r.band1.switch_name(), r.band2.switch_name()), ("2.4G 频段", "6G 频段"));
        assert!(!r.single);
        assert_eq!((r.channel_slot(), r.channel_band().channel_name()), (2, "6G 信道"));
        let r = Radios::of(&snap("5g", "6g", "5g_6g"));
        assert_eq!((r.band1.switch_name(), r.band2.switch_name()), ("5G 频段", "6G 频段"));
        let r = Radios::of(&snap("2g", "5g", "2g_5g"));
        assert_eq!(r.channel_band().channel_name(), "5G 信道");
        assert_eq!(Band::G2.channel_name(), "2.4G 信道");
    }

    #[test]
    fn single_band_mode_uses_the_first_radio_only() {
        for (b, mode) in [("6g", "6g"), ("5g", "5g"), ("2g", "2g")] {
            let r = Radios::of(&snap(b, "5g", mode));
            assert!(r.single, "{mode}");
            assert_eq!(r.channel_slot(), 1);
            assert_eq!(r.channel_band(), r.band1);
        }
        assert!(!Radios::of(&snap("2g", "6g", "2g_6g_split")).single);
        assert!(!Radios::of(&snap("2g", "5g", "custom")).single);
    }

    #[test]
    fn an_older_core_reads_as_stock_2_4_and_5() {
        let r = Radios::of(&snap("", "", ""));
        assert_eq!(r, Radios { band1: Band::G2, band2: Band::G5, single: false });
        assert_eq!((r.band1.switch_name(), r.band2.switch_name(), r.channel_band().channel_name()), ("2.4G 频段", "5G 频段", "5G 信道"));
        assert_eq!(Band::parse("7g", Band::G5), Band::G5);
    }

    #[test]
    fn channel_text_reads_uci() {
        assert_eq!(channel_text("37", "EHT320"), "37 · 320 MHz");
        assert_eq!(channel_text("0", "HE80"), "自动 · 80 MHz");
        assert_eq!(channel_text("auto", ""), "自动");
        assert_eq!(channel_text("6", "HE40"), "6 · 40 MHz");
    }
}
