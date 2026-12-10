# Operator logos

**English** · [中文](README.zh-CN.md)

`<slug>.svg` (slugs in `crates/luyaz-web/src/oplogo.rs`). Operators without a logo show the first character of their name.
Logos are the operators' trademarks and are used only to identify the connected network. The SVGs ship with the public release; `cmlink.png` is binary and not published.

Sources (2026-09-25):
- Wikipedia / Wikimedia Commons: three-hk, csl, chunghwa, kt, skt, singtel, starhub, m1, docomo, softbank, au, smartone.
- Simple Icons (monochrome, colored with their recorded brand color): att, verizon, rakuten, t-mobile-us (Deutsche Telekom's T).
- Wikipedia: china-mobile (2019 version, also used for cmhk), china-telecom; Wikimedia Commons: lguplus.
- companieslogo.com: china-unicom, fetnet, taiwan-mobile.
- Missing: China Broadnet (only AI format online, no SVG); shows "中".
- docomo.svg: replaced 2026-09-26 with the current red version (DOCOMO Red #CC0033, mark + NTT docomo), taken from the docomo.ne.jp header SVG with the black tagline removed.
- Updated after the 2026-09-26 check: ctm.svg (new, zh.wikipedia File:CTM logo.svg, includes 「澳門電訊」), softbank.svg (gray version from the softbank.jp 2026 header; the yellow one is SoftBank Group's),
  verizon.svg (Commons Verizon 2024.svg, red check dropped since 2024), rakuten.svg (Commons Rakuten Mobile logo.svg; the old one was Rakuten Group's R).
  The other 19 were checked as current. 3 Macau uses three-hk, Macau China Telecom uses china-telecom, China Unicom HK uses china-unicom, PCCW/HKT uses csl.
- cmlink.png: 2026-09-26, the logo@3x.png from the esim.cmlink.com header (no official SVG), with "| eSIM" cropped. The touch screen picks it when the card's SPN is CMLink (IMSI 454-12 is shared with CMHK); the web UI only uses SVGs, so it's unused there for now.
- Added 2026-12-05 (Wikimedia Commons): telcel (Telcel logo 2022.svg), movistar (Movistar 2020 logo.svg), tim (TIM logo (2016-present).svg), rogers (Rogers logo.svg), bell (Bell logo.svg, a 4-unit transparent margin added so the touch-screen script's corner flood-fill does not eat the "B"), telus (Telus-Logo.svg). AT&T México uses att.
