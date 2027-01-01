//! 从短信正文里抽验证码。触屏和网页用的是同一个判断。
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0

/// 看得出是验证码短信的字眼（小写比对）。
const CODE_WORDS: [&str; 16] = [
    "验证码",
    "驗證碼",
    "校验码",
    "校驗碼",
    "动态码",
    "動態碼",
    "确认码",
    "確認碼",
    "认证码",
    "認證碼",
    "安全码",
    "取件码",
    "code",
    "otp",
    "passcode",
    "verification",
];

/// 抽验证码：要有验证码的字眼；取字眼后面第一串 4–8 位数字，后面没有就取前面最近的一串。
pub fn code_of(text: &str) -> Option<String> {
    let low: Vec<char> = text.chars().flat_map(char::to_lowercase).collect();
    let at = CODE_WORDS.iter().filter_map(|w| find(&low, w)).min()?;
    let mut runs = Vec::new();
    let mut i = 0;
    while i < low.len() {
        if low[i].is_ascii_digit() {
            let start = i;
            while i < low.len() && low[i].is_ascii_digit() {
                i += 1;
            }
            if (4..=8).contains(&(i - start)) {
                runs.push((start, low[start..i].iter().collect::<String>()));
            }
        } else {
            i += 1;
        }
    }
    let after = runs.iter().find(|(s, _)| *s > at);
    after
        .or_else(|| runs.iter().rev().find(|(s, _)| *s < at))
        .map(|(_, r)| r.clone())
}

fn find(hay: &[char], needle: &str) -> Option<usize> {
    let n: Vec<char> = needle.chars().collect();
    hay.windows(n.len()).position(|w| w == n.as_slice())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_come_from_messages_that_say_so() {
        assert_eq!(
            code_of("您的验证码是 482913，5 分钟内有效").as_deref(),
            Some("482913")
        );
        assert_eq!(
            code_of("【某行】123456（动态码），请勿告诉他人").as_deref(),
            Some("123456")
        );
        assert_eq!(
            code_of("Your verification code is 7710.").as_deref(),
            Some("7710")
        );
        assert_eq!(
            code_of("G-552190 is your Google code").as_deref(),
            Some("552190")
        );
        // 没有字眼、只有太短或太长的数字
        assert_eq!(code_of("订单 20261027 已发货"), None);
        assert_eq!(code_of("验证码将于 5 分钟后过期"), None);
        assert_eq!(code_of(&format!("验证码请拨 {}", "9".repeat(11))), None);
    }
}
