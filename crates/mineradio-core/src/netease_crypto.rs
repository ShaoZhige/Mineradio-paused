//! `NeteaseCloudMusicApi/util/crypto.js` 的逐函数移植。
//!
//! 这一层只做**纯算法**：给定明文与密钥，端出与 Node 侧逐字节一致的密文。随机数、
//! 时钟、网络、cookie 落盘全在宿主，因此这里每个函数都是确定的，可以直接拿录制回放钉。
//!
//! 三个协议（照 SDK 原文）：
//!
//! - `weapi`：明文 → AES-128-CBC(presetKey, iv) → 再 AES-128-CBC(随机 16 字符 secretKey, iv)，
//!   base64。secretKey **倒序**后做裸 RSA（无任何填充）得到 `encSecKey`。
//! - `linuxapi`：明文 → AES-128-ECB(linuxapiKey)，hex 大写。
//! - `eapi`：`url-36cd479b6b5-明文-36cd479b6b5-md5('nobody'+url+'use'+明文+'md5forencrypt')`
//!   → AES-128-ECB(eapiKey)，hex 大写。
//!
//! # 为什么用 num-bigint 而不是 rsa crate
//!
//! node-forge 的 `publicKey.encrypt(str, 'NONE')` 是**不做填充**的裸 RSA：把字节串当
//! 大端整数做一次 `m^e mod n`，再把结果左侧补零到模长（128 字节）。RustCrypto 的
//! `rsa` 只给 PKCS#1 v1.5 与 OAEP，表达不了 raw；而把 PKCS#1 的填充去掉再自己补零，
//! 结果与 `rsa` 内部的模幂完全一样，所以只借 `num-bigint` 的 `modpow`。
//!
//! # 已知偏差
//!
//! - CryptoJS 的 PKCS#7 **反填充不校验**（只按最后一字节截断），这里照抄同一行为；
//!   非法 UTF-8 在 JS 侧会抛 `Malformed UTF-8 data`，Rust 侧返回 `None`。
//! - `crypto.js` 里的 `decrypt(cipher)` 是死代码：key 以**字符串**传入，CryptoJS 会走
//!   OpenSSL KDF 并按随机 salt 派生，永远解不出原文。Mineradio 也未调用，不移植。

use aes::cipher::generic_array::GenericArray;
use aes::cipher::{BlockDecryptMut, BlockEncryptMut, KeyInit, KeyIvInit};
use base64::Engine as _;
use num_bigint::BigUint;
use serde_json::{json, Value};

use crate::js::{js_string, js_stringify};

/// weapi 第一次 CBC 用的固定密钥。
pub const WEAPI_PRESET_KEY: &str = "0CoJUm6Qyw8W8jud";
/// weapi 两次 CBC 共用的 IV。
pub const WEAPI_IV: &str = "0102030405060708";
/// linuxapi 的 AES-ECB 密钥。
pub const LINUXAPI_KEY: &str = "rFgB&h#%2?^eDg:Q";
/// eapi 的 AES-ECB 密钥。
pub const EAPI_KEY: &str = "e82ckenh8dichen8";
/// eapi 三段拼接用的分隔串（`url-<这个>-data-<这个>-md5`）。
pub const EAPI_SEPARATOR: &str = "-36cd479b6b5-";
/// weapi 随机密钥的字母表（注意是大写排在小写之后）。
pub const SECRET_ALPHABET: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";

/// `crypto.js` 里写死的 1024 位公钥，原样保留以便和源码对照。
pub const WEAPI_PUBLIC_KEY_PEM: &str = "-----BEGIN PUBLIC KEY-----\n\
MIGfMA0GCSqGSIb3DQEBAQUAA4GNADCBiQKBgQDgtQn2JZ34ZC28NWYpAUd98iZ37BUrX/aKzmFbt7clFSs6sXqHauqKWqdtLkF2KexO40H1YTX8z2lSgBBOAxLsvaklV8k4cBFK9snQXE9/DDaFt6Rr7iVZMldczhC0JNgTz+SHXT6CBHuX3e9SdB1Ua44oncaTWz7OBGLbCiK45wIDAQAB\n\
-----END PUBLIC KEY-----";

/// 上面 PEM 里的模数（去掉 DER 的符号位前导零），128 字节。
///
/// 单测 `public_key_constants_match_the_pem` 会把它和 PEM 重新解出来的值比对，
/// 防止有人手改 PEM 却忘了改这里。
const WEAPI_MODULUS_HEX: &str = "e0b509f6259df8642dbc35662901477df22677ec152b5ff68ace615bb7b725152b3ab17a876aea8a5aa76d2e417629ec4ee341f56135fccf695280104e0312ecbda92557c93870114af6c9d05c4f7f0c3685b7a46bee255932575cce10b424d813cfe4875d3e82047b97ddef52741d546b8e289dc6935b3ece0462db0a22b8e7";
const WEAPI_EXPONENT: u32 = 65_537;
/// 模长的字节数，`encSecKey` 输出固定 128 字节。
const WEAPI_KEY_BYTES: usize = 128;
const AES_BLOCK: usize = 16;

/// AES 的链接模式。CryptoJS 侧由 `mode.toUpperCase()` 决定。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AesMode {
    Cbc,
    Ecb,
}

/// `aesEncrypt` 的 `format` 实参：`'base64'` 走 `toString()`，其余走 hex 大写。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AesFormat {
    Base64,
    Hex,
}

/// `aesEncrypt(text, mode, key, iv, format)`。
///
/// key 长度决定 AES-128/192/256；ECB 忽略 iv。文本按 UTF-8 编码后做 PKCS#7 填充。
///
/// key 长度不是 16/24/32 时 JS 侧会抛错（CryptoJS 拒绝非法密钥长度），这里返回
/// `None` 让调用方决定怎么报。
pub fn aes_encrypt(
    text: &str,
    mode: AesMode,
    key: &str,
    iv: &str,
    format: AesFormat,
) -> Option<String> {
    let padded = pkcs7_pad(text.as_bytes());
    let mut buffer = padded;
    encrypt_blocks_in_place(key.as_bytes(), iv.as_bytes(), &mut buffer, mode)?;
    Some(match format {
        AesFormat::Base64 => base64::engine::general_purpose::STANDARD.encode(&buffer),
        AesFormat::Hex => hex_upper(&buffer),
    })
}

/// `aesDecrypt(ciphertext, key, iv, format)` 的 UTF-8 版本。
///
/// 照抄 CryptoJS 的两点：ECB 是写死的（iv 只影响 CBC 分支，而 CBC 分支在本函数里
/// 也用不上）；反填充不校验，按最后一字节截断。`None` 对应 JS 抛
/// `Malformed UTF-8 data`。
pub fn aes_decrypt_utf8(ciphertext: &str, key: &str, format: AesFormat) -> Option<String> {
    let raw = match format {
        AesFormat::Base64 => base64::engine::general_purpose::STANDARD
            .decode(ciphertext)
            .ok()?,
        AesFormat::Hex => hex_decode(ciphertext)?,
    };
    // CryptoJS 的 `_process` 解密时不 flush，末尾不足一整块的字节直接丢弃
    // （15 字节的密文解出来是空串，不报错）。
    let usable = raw.len() / AES_BLOCK * AES_BLOCK;
    let mut buffer = raw;
    buffer.truncate(usable);
    decrypt_blocks_in_place(key.as_bytes(), &mut buffer)?;
    let plain = cryptojs_unpad(&buffer);
    String::from_utf8(plain.to_vec()).ok()
}

/// `weapi(object)` 里的 `params` 与 `encSecKey`。
///
/// JS 版在函数内部用 `Math.random()` 生成 16 字符 secretKey；Rust 版把它提成参数，
/// 这样同一组输入永远得到同一组输出，回放才能逐字节比对。宿主侧的生成器见
/// [`secret_key_from_randoms`]。
pub fn weapi(object: &Value, secret_key: &str) -> Value {
    let text = js_stringify(object);
    // 第一次用固定密钥，第二次用一次性密钥。两次都是 CBC + 同一个 IV。
    let inner = aes_encrypt(
        &text,
        AesMode::Cbc,
        WEAPI_PRESET_KEY,
        WEAPI_IV,
        AesFormat::Base64,
    )
    .unwrap_or_default();
    let params = aes_encrypt(
        &inner,
        AesMode::Cbc,
        secret_key,
        WEAPI_IV,
        AesFormat::Base64,
    )
    .unwrap_or_default();
    json!({ "params": params, "encSecKey": enc_sec_key(secret_key) })
}

/// `secretKey` 倒序后做裸 RSA，输出 128 字节的小写 hex。
pub fn enc_sec_key(secret_key: &str) -> String {
    let reversed: String = secret_key.chars().rev().collect();
    let bytes = reversed.as_bytes();
    let modulus = BigUint::parse_bytes(WEAPI_MODULUS_HEX.as_bytes(), 16).expect("模数常量写坏了");
    let message = BigUint::from_bytes_be(bytes);
    let cipher = message.modpow(&BigUint::from(WEAPI_EXPONENT), &modulus);
    let mut out = cipher.to_bytes_be();
    // node-forge 会左侧补零填满模长；正常情况 128 字节，这里仍按常量补齐以防万一。
    if out.len() < WEAPI_KEY_BYTES {
        let mut padded = vec![0u8; WEAPI_KEY_BYTES - out.len()];
        padded.append(&mut out);
        out = padded;
    }
    hex_lower(&out)
}

/// `weapi` 里那 16 个 `Math.round(Math.random() * 61)` 取到的字符。
///
/// 传入的长度不足 16 时按 JS 的循环语义重复取（调用方一般给满 16 个）。
pub fn secret_key_from_randoms(randoms: &[f64]) -> String {
    if randoms.is_empty() {
        return String::new();
    }
    let alphabet: Vec<char> = SECRET_ALPHABET.chars().collect();
    (0..16)
        .map(|index| {
            let roll = crate::js::js_round(randoms[index % randoms.len()] * 61.0);
            // `charAt` 越界给空串；Math.round 的结果落在 0..=61，正常不会越界。
            alphabet.get(roll as usize).copied().unwrap_or(' ')
        })
        .collect()
}

/// `linuxapi(object)`：`{ eparams }`。
pub fn linuxapi(object: &Value) -> Value {
    let text = js_stringify(object);
    let eparams =
        aes_encrypt(&text, AesMode::Ecb, LINUXAPI_KEY, "", AesFormat::Hex).unwrap_or_default();
    json!({ "eparams": eparams })
}

/// `eapi(url, object)`：`{ params }`。
///
/// `object` 是对象（含数组 / `null`）时先 `JSON.stringify`，否则按 `String(object)`
/// 处理 —— JS 的判据是 `typeof object === 'object'`，`null` 也算对象。
pub fn eapi(url: &str, object: &Value) -> Value {
    let text = match object {
        Value::Object(_) | Value::Array(_) | Value::Null => js_stringify(object),
        other => js_string(other),
    };
    let message = format!("nobody{url}use{text}md5forencrypt");
    let digest = hex_lower(&md5_digest(message.as_bytes()));
    let joined = format!("{url}{EAPI_SEPARATOR}{text}{EAPI_SEPARATOR}{digest}");
    let params =
        aes_encrypt(&joined, AesMode::Ecb, EAPI_KEY, "", AesFormat::Hex).unwrap_or_default();
    json!({ "params": params })
}

/// `eapiResDecrypt(encryptedParams)`：解密 `{ params }` 的响应体。
///
/// 只实现非 `aeapi` 分支，也就是 Mineradio 实际走的路径：`APP_CONF.encryptResponse`
/// 是 `false`，`use_e_r` 恒假，SDK 里 gzip 那条永远进不去。JS 的 `try/catch` 用
/// `None` 表达。
pub fn eapi_response_decrypt(encrypted_hex: &str) -> Option<Value> {
    let text = aes_decrypt_utf8(encrypted_hex, EAPI_KEY, AesFormat::Hex)?;
    serde_json::from_str(&text).ok()
}

/// `eapiReqDecrypt(encryptedParams)` 的结果：URL 与原始数据。
#[derive(Debug, Clone, PartialEq)]
pub struct EapiRequest {
    pub url: String,
    pub data: Value,
}

/// `eapiReqDecrypt(encryptedParams)`：调试接口用，把请求体还原成 `{ url, data }`。
///
/// JS 侧正则 `/(.*?)-36cd...-(.*?)-36cd...-(.*)/` 是懒惰匹配，等价于「按分隔串
/// 从左到右切三段」。`data` 那一段若 `JSON.parse` 失败，JS 会**抛异常**而不是返回
/// `null`，这里同样返回 `None`。
pub fn eapi_request_decrypt(encrypted_hex: &str) -> Option<EapiRequest> {
    let text = aes_decrypt_utf8(encrypted_hex, EAPI_KEY, AesFormat::Hex)?;
    let (url, rest) = text.split_once(EAPI_SEPARATOR)?;
    let (data, _digest) = rest.split_once(EAPI_SEPARATOR)?;
    let data = serde_json::from_str(data).ok()?;
    Some(EapiRequest {
        url: url.to_string(),
        data,
    })
}

// ---------- 内部实现 ----------

/// CryptoJS 的 `Pkcs7.pad`：整块数据也补满一块（pad = 16 而不是 0）。
fn pkcs7_pad(data: &[u8]) -> Vec<u8> {
    let pad = AES_BLOCK - data.len() % AES_BLOCK;
    let mut out = Vec::with_capacity(data.len() + pad);
    out.extend_from_slice(data);
    out.extend(std::iter::repeat_n(pad as u8, pad));
    out
}

/// CryptoJS 的 `Pkcs7.unpad`：**不校验**填充字节，只按最后一字节截断。
///
/// 长度不够时 `sigBytes` 会变负，JS 的输出随之失常；这里用饱和减法当成空串。
fn cryptojs_unpad(data: &[u8]) -> &[u8] {
    let Some(&last) = data.last() else {
        return data;
    };
    let keep = data.len().saturating_sub(last as usize);
    &data[..keep]
}

fn encrypt_blocks_in_place(key: &[u8], iv: &[u8], data: &mut [u8], mode: AesMode) -> Option<()> {
    if !data.len().is_multiple_of(AES_BLOCK) {
        return None;
    }
    // CryptoJS 的 ECB 完全忽略 IV，这里给全零占位（cbc::Encryptor 要求一个合法 IV）。
    let mut initial_iv = [0u8; AES_BLOCK];
    if iv.len() == AES_BLOCK {
        initial_iv.copy_from_slice(iv);
    }

    // 链模式由 `cbc::Encryptor::encrypt_block_mut` **自己**维护，这里绝不能再按块
    // 做一次 XOR —— 那是双链，密文会全错（第一版的教训）。
    macro_rules! run {
        ($cipher:expr) => {{
            let mut cipher = $cipher;
            for chunk in data.chunks_exact_mut(AES_BLOCK) {
                cipher.encrypt_block_mut(GenericArray::from_mut_slice(chunk));
            }
        }};
    }

    match (key.len(), mode) {
        (16, AesMode::Cbc) => {
            run!(cbc::Encryptor::<aes::Aes128>::new_from_slices(key, &initial_iv).ok()?)
        }
        (24, AesMode::Cbc) => {
            run!(cbc::Encryptor::<aes::Aes192>::new_from_slices(key, &initial_iv).ok()?)
        }
        (32, AesMode::Cbc) => {
            run!(cbc::Encryptor::<aes::Aes256>::new_from_slices(key, &initial_iv).ok()?)
        }
        (16, AesMode::Ecb) => run!(aes::Aes128::new_from_slice(key).ok()?),
        (24, AesMode::Ecb) => run!(aes::Aes192::new_from_slice(key).ok()?),
        (32, AesMode::Ecb) => run!(aes::Aes256::new_from_slice(key).ok()?),
        _ => return None,
    }
    Some(())
}

fn decrypt_blocks_in_place(key: &[u8], data: &mut [u8]) -> Option<()> {
    if !data.len().is_multiple_of(AES_BLOCK) {
        return None;
    }

    macro_rules! run {
        ($cipher:expr) => {{
            let mut cipher = $cipher;
            for chunk in data.chunks_exact_mut(AES_BLOCK) {
                cipher.decrypt_block_mut(GenericArray::from_mut_slice(chunk));
            }
        }};
    }

    match key.len() {
        16 => run!(aes::Aes128::new_from_slice(key).ok()?),
        24 => run!(aes::Aes192::new_from_slice(key).ok()?),
        32 => run!(aes::Aes256::new_from_slice(key).ok()?),
        _ => return None,
    }
    Some(())
}

/// MD5 摘要的原始字节。eapi 只用到它的 hex 形式，但单独拆出来便于测试。
fn md5_digest(data: &[u8]) -> [u8; 16] {
    use md5::{Digest, Md5};
    let mut hasher = Md5::new();
    hasher.update(data);
    hasher.finalize().into()
}

fn hex_lower(bytes: &[u8]) -> String {
    const TABLE: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(TABLE[(byte >> 4) as usize] as char);
        out.push(TABLE[(byte & 0x0f) as usize] as char);
    }
    out
}

fn hex_upper(bytes: &[u8]) -> String {
    hex_lower(bytes).to_uppercase()
}

fn hex_decode(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(text.len() / 2);
    let mut index = 0;
    while index < bytes.len() {
        let high = (bytes[index] as char).to_digit(16)?;
        let low = (bytes[index + 1] as char).to_digit(16)?;
        out.push((high * 16 + low) as u8);
        index += 2;
    }
    Some(out)
}

/// 供测试与宿主检查用：把 PEM 里的公钥解成模数与指数。
#[cfg(test)]
fn pem_modulus_exponent(pem: &str) -> Option<(Vec<u8>, u32)> {
    let body: String = pem
        .lines()
        .filter(|line| !line.starts_with("-----"))
        .collect::<Vec<_>>()
        .join("");
    let der = base64::engine::general_purpose::STANDARD
        .decode(body)
        .ok()?;
    // 极简 DER 扫描：取前两个 INTEGER，正好是 n 与 e。
    let mut integers: Vec<Vec<u8>> = Vec::new();
    let mut index = 0;
    while index + 1 < der.len() && integers.len() < 2 {
        if der[index] == 0x02 {
            // DER 的长度有两种：<0x80 是短格式，否则首字节的高位是长度字节数。
            let first = der[index + 1] as usize;
            let (len, start) = if first < 0x80 {
                (first, index + 2)
            } else {
                let width = first & 0x7f;
                let mut value = 0usize;
                for offset in 0..width {
                    value = (value << 8) | der[index + 2 + offset] as usize;
                }
                (value, index + 2 + width)
            };
            let end = start + len;
            if end > der.len() {
                return None;
            }
            integers.push(der[start..end].to_vec());
            index = end;
        } else {
            index += 1;
        }
    }
    let modulus = integers.first()?.clone();
    let exponent_bytes = integers.get(1)?;
    let exponent = exponent_bytes
        .iter()
        .fold(0u32, |acc, byte| (acc << 8) | u32::from(*byte));
    Some((modulus, exponent))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_key_constants_match_the_pem() {
        let (modulus, exponent) = pem_modulus_exponent(WEAPI_PUBLIC_KEY_PEM).expect("PEM 解析失败");
        // DER 的 INTEGER 带一个符号位前导零，去掉再比。
        let stripped: Vec<u8> = modulus
            .iter()
            .copied()
            .skip_while(|byte| *byte == 0)
            .collect();
        assert_eq!(hex_lower(&stripped), WEAPI_MODULUS_HEX);
        assert_eq!(stripped.len(), WEAPI_KEY_BYTES);
        assert_eq!(exponent, WEAPI_EXPONENT);
    }

    #[test]
    fn pkcs7_adds_a_full_block_for_aligned_input() {
        assert_eq!(pkcs7_pad(b"").len(), 16);
        assert_eq!(pkcs7_pad(b"0123456789abcdef").len(), 32);
        assert_eq!(*pkcs7_pad(b"").last().unwrap(), 16);
        assert_eq!(*pkcs7_pad(b"0123456789abcdef").last().unwrap(), 16);
        assert_eq!(*pkcs7_pad(b"0123456789abcde").last().unwrap(), 1);
    }

    #[test]
    fn cryptojs_unpad_ignores_the_padding_bytes() {
        // 正常的 PKCS#7。
        assert_eq!(cryptojs_unpad(b"abc\x03\x03\x03"), b"abc");
        // 最后一字节是 1，只砍一个 —— 哪怕前面不是合法的填充。
        assert_eq!(cryptojs_unpad(b"abcX\x01"), b"abcX");
        // 最后一字节是 0：CryptoJS 一个字节也不砍。
        assert_eq!(cryptojs_unpad(b"abc\x00"), b"abc\x00");
    }

    #[test]
    fn secret_key_uses_the_base62_alphabet() {
        let key = secret_key_from_randoms(&[0.0; 16]);
        assert_eq!(key, "aaaaaaaaaaaaaaaa");
        let key = secret_key_from_randoms(&[1.0; 16]);
        assert_eq!(key, "9999999999999999");
        // 0.5 * 61 = 30.5，Math.round 进到 31 → 'F'。
        assert_eq!(&secret_key_from_randoms(&[0.5; 16])[..1], "F");
    }

    #[test]
    fn enc_sec_key_is_128_bytes_of_lowercase_hex() {
        let hex = enc_sec_key("abcdefghijklmnop");
        assert_eq!(hex.len(), WEAPI_KEY_BYTES * 2);
        assert!(hex
            .chars()
            .all(|ch| ch.is_ascii_hexdigit() && !ch.is_ascii_uppercase()));
    }

    #[test]
    fn eapi_round_trips_through_its_own_decryptor() {
        let url = "/api/song/enhance/player/url/v1";
        let payload = json!({ "ids": "[1,2]", "level": "exhigh" });
        let encrypted = eapi(url, &payload);
        let hex = encrypted["params"].as_str().unwrap();
        let restored = eapi_request_decrypt(hex).expect("应当能解回");
        assert_eq!(restored.url, url);
        assert_eq!(restored.data, payload);
    }

    #[test]
    fn eapi_response_decrypt_rejects_non_json_plaintext() {
        let cipher = aes_encrypt("not json", AesMode::Ecb, EAPI_KEY, "", AesFormat::Hex).unwrap();
        assert!(eapi_response_decrypt(&cipher).is_none());
    }

    #[test]
    fn invalid_key_lengths_are_rejected() {
        assert!(aes_encrypt("x", AesMode::Cbc, "short", WEAPI_IV, AesFormat::Base64).is_none());
        assert!(aes_encrypt("x", AesMode::Ecb, "exactly-17-bytes!", "", AesFormat::Hex).is_none());
    }

    #[test]
    fn hex_helpers_round_trip() {
        assert_eq!(hex_upper(&[0x00, 0xab, 0xff]), "00ABFF");
        assert_eq!(hex_lower(&[0x00, 0xab, 0xff]), "00abff");
        assert_eq!(hex_decode("00abff").unwrap(), vec![0x00, 0xab, 0xff]);
        assert!(hex_decode("abc").is_none());
        assert!(hex_decode("zz").is_none());
    }
}
