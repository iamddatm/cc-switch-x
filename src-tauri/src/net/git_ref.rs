//! Git Smart HTTP `info/refs` 的 pkt-line 解析：只取目标分支的 commit SHA。
//!
//! 响应形如：
//! ```text
//! 001e# service=git-upload-pack\n
//! 0000
//! 003f<40 位十六进制 SHA> refs/heads/main\0multi_ack ...\n
//! ...
//! 0000
//! ```
//! 每条 pkt-line 的前 4 个十六进制字符是包含这 4 字节在内的总长度。
//! 分支可能排在大量 tag 之后，所以流式读取时命中即可提前返回；
//! 达到上限仍未命中则由调用方放弃探测、回退到完整下载。

/// 探测响应只读这么多字节：正常仓库的 refs 远小于此，
/// 超出说明仓库异常或对端行为不符，继续读没有意义。
pub(super) const MAX_REFS_BYTES: usize = 512 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum RefParse {
    /// 找到目标分支及其 commit SHA。
    Complete(String),
    /// 数据还不完整，继续读。
    NeedMore,
    /// 响应不是合法的 pkt-line。
    Invalid,
}

/// 在已读到的字节里查找 `refs/heads/<branch>` 对应的 SHA。
///
/// `eof` 表示缓冲区已是全部数据；此时仍解析不出目标分支则判定失败，
/// 而不是继续等待永远不会到来的字节。
pub(super) fn parse_branch_sha(buf: &[u8], branch: &str, eof: bool) -> RefParse {
    let target = format!("refs/heads/{branch}");
    let mut pos = 0;
    while pos + 4 <= buf.len() {
        let Some(len) = parse_hex4(&buf[pos..pos + 4]) else {
            return RefParse::Invalid;
        };
        // 0 是 flush-pkt；1/2 是 delim / response-end，同样只占 4 字节。
        if len < 4 {
            pos += 4;
            continue;
        }
        let end = pos + len;
        if end > buf.len() {
            return if eof {
                RefParse::Invalid
            } else {
                RefParse::NeedMore
            };
        }
        if let Some((sha, name, capabilities)) = parse_ref_line(&buf[pos + 4..end]) {
            // HEAD 行声明默认分支（symref=HEAD:refs/heads/<分支>），
            // 命中时连后面的 refs 列表都不必扫。
            let resolved = name == target
                || (name == "HEAD" && symref_branch(capabilities) == Some(target.as_str()));
            if resolved {
                return RefParse::Complete(sha.to_string());
            }
        }
        pos = end;
    }
    if eof {
        RefParse::Invalid
    } else {
        RefParse::NeedMore
    }
}

/// 解析一条 ref 行：`<40 位 SHA> <refname>[\0<capabilities>]\n`。
/// `# service=...` 能力行与格式不符的行返回 None，由调用方跳过。
fn parse_ref_line(line: &[u8]) -> Option<(&str, &str, &str)> {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    let line = std::str::from_utf8(line).ok()?;
    if line.starts_with('#') {
        return None;
    }
    let (sha, rest) = line.split_once(' ')?;
    if sha.len() != 40 || !sha.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let (name, capabilities) = match rest.split_once('\0') {
        Some((name, capabilities)) => (name, capabilities),
        None => (rest, ""),
    };
    Some((sha, name.trim_end_matches('\n'), capabilities))
}

/// 从 HEAD 行的 capabilities 里取 `symref=HEAD:<ref>` 声明的默认分支。
fn symref_branch(capabilities: &str) -> Option<&str> {
    capabilities
        .split(' ')
        .find_map(|capability| capability.strip_prefix("symref=HEAD:"))
}

fn parse_hex4(bytes: &[u8]) -> Option<usize> {
    if bytes.len() != 4 {
        return None;
    }
    let mut value = 0usize;
    for &byte in bytes {
        let digit = match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            b'A'..=b'F' => byte - b'A' + 10,
            _ => return None,
        };
        value = value * 16 + digit as usize;
    }
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refs_response(entries: &[(&str, &str)]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"001e# service=git-upload-pack\n0000");
        for (sha, name) in entries {
            let line = format!("{sha} {name}\0multi_ack side-band-64k\n");
            out.extend_from_slice(format!("{:04x}", line.len() + 4).as_bytes());
            out.extend_from_slice(line.as_bytes());
        }
        out.extend_from_slice(b"0000");
        out
    }

    const SHA_A: &str = "0123456789abcdef0123456789abcdef01234567";
    const SHA_B: &str = "89abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn finds_branch_sha_after_tags() {
        let buf = refs_response(&[
            (SHA_A, "refs/tags/v1"),
            (SHA_B, "refs/heads/dev"),
            (SHA_A, "refs/heads/main"),
        ]);
        assert_eq!(
            parse_branch_sha(&buf, "main", true),
            RefParse::Complete(SHA_A.into())
        );
        assert_eq!(
            parse_branch_sha(&buf, "dev", true),
            RefParse::Complete(SHA_B.into())
        );
    }

    #[test]
    fn reports_need_more_until_the_target_arrives() {
        let full = refs_response(&[(SHA_A, "refs/heads/main")]);
        // 截在目标行中间：未到 eof 时应继续读，而不是判失败。
        let partial = &full[..full.len() - 10];
        assert_eq!(parse_branch_sha(partial, "main", false), RefParse::NeedMore);
        assert_eq!(parse_branch_sha(partial, "main", true), RefParse::Invalid);
    }

    #[test]
    fn missing_branch_or_malformed_input_is_invalid() {
        let buf = refs_response(&[(SHA_A, "refs/heads/main")]);
        assert_eq!(parse_branch_sha(&buf, "release", true), RefParse::Invalid);
        assert_eq!(parse_branch_sha(b"zzzz", "main", true), RefParse::Invalid);
        // 长度声称超出缓冲区且已到 eof。
        assert_eq!(parse_branch_sha(b"0100abc", "main", true), RefParse::Invalid);
    }

    #[test]
    fn resolves_default_branch_from_head_symref() {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"001e# service=git-upload-pack\n0000");
        let head = format!("{SHA_A} HEAD\0multi_ack symref=HEAD:refs/heads/trunk\n");
        buf.extend_from_slice(format!("{:04x}", head.len() + 4).as_bytes());
        buf.extend_from_slice(head.as_bytes());
        buf.extend_from_slice(b"0000");

        // 默认分支直接复用 HEAD 的 SHA，不必等后面的 refs 列表。
        assert_eq!(
            parse_branch_sha(&buf, "trunk", false),
            RefParse::Complete(SHA_A.into())
        );
        // symref 指向别的分支时，HEAD 的 SHA 不能张冠李戴。
        assert_eq!(parse_branch_sha(&buf, "main", true), RefParse::Invalid);
    }

    #[test]
    fn tolerates_protocol_control_packets() {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"0001");
        let line = format!("{SHA_A} refs/heads/main\0\n");
        buf.extend_from_slice(format!("{:04x}", line.len() + 4).as_bytes());
        buf.extend_from_slice(line.as_bytes());
        buf.extend_from_slice(b"0002");
        assert_eq!(
            parse_branch_sha(&buf, "main", true),
            RefParse::Complete(SHA_A.into())
        );
    }
}
