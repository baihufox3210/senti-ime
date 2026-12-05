use std::collections::hash_map::DefaultHasher;
use std::fs::{self, File};
use std::hash::{Hash, Hasher};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

const T_U8: u32 = 0;
const T_BOOL: u32 = 7;
const T_U32: u32 = 4;
const T_STRING: u32 = 8;
const T_ARRAY: u32 = 9;
const RECURRENT_SUFFIX: &str = "attention.recurrent_layers";
const RECURRENT_REPLACEMENT: &str = "attention.recurrent_ignore";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Patch {
    pub offset: u64,
    pub bytes: Vec<u8>,
}

struct Kv {
    key: String,
    key_pos: u64,
    ty: u32,
    value_pos: u64,
}

struct Parsed {
    arch: Option<String>,
    kvs: Vec<Kv>,
    tensors: Vec<String>,
}

fn bad(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

fn read_u32<R: Read>(r: &mut R) -> io::Result<u32> {
    let mut b = [0; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}

fn read_u64<R: Read>(r: &mut R) -> io::Result<u64> {
    let mut b = [0; 8];
    r.read_exact(&mut b)?;
    Ok(u64::from_le_bytes(b))
}

fn read_string<R: Read>(r: &mut R) -> io::Result<String> {
    let n = read_u64(r)?;
    if n > 1 << 16 {
        return Err(bad("GGUF 字串過長"));
    }
    let mut buf = vec![0; n as usize];
    r.read_exact(&mut buf)?;
    String::from_utf8(buf).map_err(|_| bad("GGUF 字串不是 UTF-8"))
}

fn scalar_size(ty: u32) -> io::Result<u64> {
    Ok(match ty {
        0 | 1 | 7 => 1,
        2 | 3 => 2,
        4..=6 => 4,
        10..=12 => 8,
        _ => return Err(bad(format!("未知的 GGUF 型別 {ty}"))),
    })
}

fn skip_value<R: Seek + Read>(r: &mut R, ty: u32) -> io::Result<()> {
    match ty {
        T_STRING => {
            let n = read_u64(r)?;
            r.seek(SeekFrom::Current(n as i64))?;
        }
        T_ARRAY => {
            let elem = read_u32(r)?;
            let n = read_u64(r)?;
            if elem == T_STRING {
                for _ in 0..n {
                    let len = read_u64(r)?;
                    r.seek(SeekFrom::Current(len as i64))?;
                }
            } else if elem == T_ARRAY {
                return Err(bad("不支援巢狀陣列"));
            } else {
                r.seek(SeekFrom::Current((scalar_size(elem)? * n) as i64))?;
            }
        }
        _ => {
            r.seek(SeekFrom::Current(scalar_size(ty)? as i64))?;
        }
    }
    Ok(())
}

fn parse<R: Read + Seek>(r: &mut R) -> io::Result<Parsed> {
    let mut magic = [0; 4];
    r.read_exact(&mut magic)?;
    if &magic != b"GGUF" {
        return Err(bad("不是 GGUF 檔案"));
    }
    let version = read_u32(r)?;
    if !(2..=3).contains(&version) {
        return Err(bad(format!("不支援的 GGUF 版本 {version}")));
    }
    let n_tensors = read_u64(r)?;
    let n_kv = read_u64(r)?;

    let mut parsed = Parsed {
        arch: None,
        kvs: Vec::new(),
        tensors: Vec::new(),
    };
    for _ in 0..n_kv {
        let key_pos = r.stream_position()? + 8;
        let key = read_string(r)?;
        let ty = read_u32(r)?;
        let value_pos = r.stream_position()?;
        if key == "general.architecture" && ty == T_STRING {
            parsed.arch = Some(read_string(r)?);
        } else {
            skip_value(r, ty)?;
        }
        parsed.kvs.push(Kv {
            key,
            key_pos,
            ty,
            value_pos,
        });
    }
    for _ in 0..n_tensors {
        let name = read_string(r)?;
        let n_dims = read_u32(r)?;
        r.seek(SeekFrom::Current(8 * n_dims as i64 + 4 + 8))?;
        parsed.tensors.push(name);
    }
    Ok(parsed)
}

fn read_u32_at<R: Read + Seek>(r: &mut R, pos: u64) -> io::Result<u32> {
    r.seek(SeekFrom::Start(pos))?;
    read_u32(r)
}

pub fn plan<R: Read + Seek>(r: &mut R) -> io::Result<Option<Vec<Patch>>> {
    let parsed = parse(r)?;
    let Some(arch) = parsed.arch.clone() else {
        return Ok(None);
    };
    let find = |suffix: &str| {
        let key = format!("{arch}.{suffix}");
        parsed.kvs.iter().find(|kv| kv.key == key)
    };
    let Some(nextn_kv) = find("nextn_predict_layers").filter(|kv| kv.ty == T_U32) else {
        return Ok(None);
    };
    let Some(block_kv) = find("block_count").filter(|kv| kv.ty == T_U32) else {
        return Err(bad("缺少 block_count"));
    };
    let nextn = read_u32_at(r, nextn_kv.value_pos)?;
    if nextn == 0 {
        return Ok(None);
    }
    let block = read_u32_at(r, block_kv.value_pos)?;
    if nextn > block {
        return Err(bad("nextn_predict_layers 大於 block_count"));
    }
    let n_layer = block - nextn;
    if parsed
        .tensors
        .iter()
        .any(|t| *t == format!("blk.{n_layer}.attn_norm.weight"))
    {
        return Ok(None);
    }

    let mut patches = vec![
        Patch {
            offset: block_kv.value_pos,
            bytes: n_layer.to_le_bytes().to_vec(),
        },
        Patch {
            offset: nextn_kv.value_pos,
            bytes: 0u32.to_le_bytes().to_vec(),
        },
    ];

    if let Some(rec) = find(RECURRENT_SUFFIX).filter(|kv| kv.ty == T_ARRAY) {
        let interval_kv = find("full_attention_interval").filter(|kv| kv.ty == T_U32);
        let Some(interval_kv) = interval_kv else {
            return Err(bad("有 recurrent_layers 但缺少 full_attention_interval"));
        };
        let interval = read_u32_at(r, interval_kv.value_pos)?;
        if interval == 0 {
            return Err(bad("full_attention_interval 不可為 0"));
        }
        r.seek(SeekFrom::Start(rec.value_pos))?;
        let elem = read_u32(r)?;
        let len = read_u64(r)?;
        if elem != T_BOOL && elem != T_U8 {
            return Err(bad("recurrent_layers 型別不支援"));
        }
        let mut flags = vec![0u8; len as usize];
        r.read_exact(&mut flags)?;
        for (i, f) in flags.iter().take(n_layer as usize).enumerate() {
            let want = !(i as u32 + 1).is_multiple_of(interval);
            if (*f != 0) != want {
                return Err(bad("recurrent_layers 與 full_attention_interval 不一致"));
            }
        }
        if flags.len() < n_layer as usize {
            return Err(bad("recurrent_layers 長度不足"));
        }
        let key_len = rec.key.len();
        let suffix_at = rec.key_pos + (key_len - RECURRENT_SUFFIX.len()) as u64;
        patches.push(Patch {
            offset: suffix_at,
            bytes: RECURRENT_REPLACEMENT.as_bytes().to_vec(),
        });
    }
    Ok(Some(patches))
}

pub fn apply<W: Write + Seek>(w: &mut W, patches: &[Patch]) -> io::Result<()> {
    for p in patches {
        w.seek(SeekFrom::Start(p.offset))?;
        w.write_all(&p.bytes)?;
    }
    Ok(())
}

pub fn ensure_compatible(path: &Path, cache_dir: &Path) -> io::Result<PathBuf> {
    let mut file = File::open(path)?;
    let Some(patches) = plan(&mut file)? else {
        return Ok(path.to_path_buf());
    };
    let meta = fs::metadata(path)?;
    let mtime = meta
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let mut hasher = DefaultHasher::new();
    path.hash(&mut hasher);
    meta.len().hash(&mut hasher);
    mtime.hash(&mut hasher);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("model");
    let dest = cache_dir.join(format!("{stem}-{:016x}.gguf", hasher.finish()));
    if dest.is_file() {
        return Ok(dest);
    }
    fs::create_dir_all(cache_dir)?;
    let tmp = dest.with_extension("gguf.tmp");
    fs::copy(path, &tmp)?;
    let mut out = fs::OpenOptions::new().write(true).open(&tmp)?;
    apply(&mut out, &patches)?;
    out.sync_all()?;
    fs::rename(&tmp, &dest)?;
    Ok(dest)
}

pub fn default_cache_dir() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("senti-ime").join("gguf-compat")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn push_str(out: &mut Vec<u8>, s: &str) {
        out.extend((s.len() as u64).to_le_bytes());
        out.extend(s.as_bytes());
    }

    fn push_kv_u32(out: &mut Vec<u8>, key: &str, v: u32) {
        push_str(out, key);
        out.extend(T_U32.to_le_bytes());
        out.extend(v.to_le_bytes());
    }

    fn build(block: u32, nextn: u32, recurrent: Option<Vec<u8>>, tensors: &[String]) -> Vec<u8> {
        let mut out = b"GGUF".to_vec();
        out.extend(3u32.to_le_bytes());
        out.extend((tensors.len() as u64).to_le_bytes());
        let n_kv = 5 + recurrent.is_some() as u64;
        out.extend(n_kv.to_le_bytes());
        push_str(&mut out, "general.architecture");
        out.extend(T_STRING.to_le_bytes());
        push_str(&mut out, "qwen35");
        push_kv_u32(&mut out, "qwen35.block_count", block);
        push_kv_u32(&mut out, "qwen35.nextn_predict_layers", nextn);
        push_kv_u32(&mut out, "qwen35.full_attention_interval", 4);
        push_str(&mut out, "tokenizer.ggml.tokens");
        out.extend(T_ARRAY.to_le_bytes());
        out.extend(T_STRING.to_le_bytes());
        out.extend(2u64.to_le_bytes());
        push_str(&mut out, "你好");
        push_str(&mut out, "world");
        if let Some(flags) = recurrent {
            push_str(&mut out, "qwen35.attention.recurrent_layers");
            out.extend(T_ARRAY.to_le_bytes());
            out.extend(T_BOOL.to_le_bytes());
            out.extend((flags.len() as u64).to_le_bytes());
            out.extend(flags);
        }
        for name in tensors {
            push_str(&mut out, name);
            out.extend(1u32.to_le_bytes());
            out.extend(1u64.to_le_bytes());
            out.extend(0u32.to_le_bytes());
            out.extend(0u64.to_le_bytes());
        }
        out
    }

    fn names(n: u32) -> Vec<String> {
        (0..n)
            .map(|i| format!("blk.{i}.attn_norm.weight"))
            .collect()
    }

    #[test]
    fn patches_missing_mtp_block_and_drops_mismatched_layer_flags() {
        let flags = vec![1, 1, 1, 0];
        let bytes = build(3, 1, Some(flags), &names(2));
        let patches = plan(&mut Cursor::new(&bytes)).unwrap().expect("需要修補");
        let mut out = bytes.clone();
        apply(&mut Cursor::new(&mut out), &patches).unwrap();
        assert_eq!(out.len(), bytes.len());
        assert_eq!(plan(&mut Cursor::new(&out)).unwrap(), None);
        let parsed = parse(&mut Cursor::new(&out)).unwrap();
        let block = parsed
            .kvs
            .iter()
            .find(|k| k.key == "qwen35.block_count")
            .unwrap();
        assert_eq!(
            read_u32_at(&mut Cursor::new(&out), block.value_pos).unwrap(),
            2
        );
        assert!(
            parsed
                .kvs
                .iter()
                .any(|k| k.key == "qwen35.attention.recurrent_ignore")
        );
        assert!(
            !parsed
                .kvs
                .iter()
                .any(|k| k.key == "qwen35.attention.recurrent_layers")
        );
    }

    #[test]
    fn leaves_consistent_files_alone() {
        let with_mtp = build(3, 1, None, &names(3));
        assert_eq!(plan(&mut Cursor::new(&with_mtp)).unwrap(), None);
        let no_nextn = build(3, 0, None, &names(3));
        assert_eq!(plan(&mut Cursor::new(&no_nextn)).unwrap(), None);
    }

    #[test]
    fn rejects_layer_flags_that_disagree_with_the_loader_default() {
        let bytes = build(3, 1, Some(vec![0, 0, 0, 0]), &names(2));
        assert!(plan(&mut Cursor::new(&bytes)).is_err());
    }

    #[test]
    fn rejects_non_gguf_input() {
        assert!(plan(&mut Cursor::new(b"not a model".to_vec())).is_err());
    }
}
