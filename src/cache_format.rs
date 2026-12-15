use jni::{
    objects::{JByteArray, JClass},
    sys::jbyteArray,
    JNIEnv,
};
use rkyv::{Archive, Serialize};

const MAGIC: &[u8; 8] = b"PRTCACHE";
const VERSION: u16 = 1;
const MAX_RECORD_BYTES: usize = 24_000_000;

#[derive(Archive, Serialize)]
struct CacheRecord {
    version: u16,
    body_hash: [u8; 32],
    body: Vec<u8>,
}

fn encode(data: &[u8]) -> crate::Result<Vec<u8>> {
    if data.is_empty() || data.len() > MAX_RECORD_BYTES {
        return Err("Text cache body size rejected".into());
    }
    let record = CacheRecord {
        version: VERSION,
        body_hash: *blake3::hash(data).as_bytes(),
        body: data.to_vec(),
    };
    let archived = rkyv::to_bytes::<rkyv::rancor::Error>(&record)
        .map_err(|_| "Text cache record encoding failed")?;
    let total = MAGIC.len().saturating_add(archived.len());
    if total > MAX_RECORD_BYTES {
        return Err("Text cache record exceeds its size limit".into());
    }
    let mut output = Vec::with_capacity(total);
    output.extend_from_slice(MAGIC);
    output.extend_from_slice(&archived);
    Ok(output)
}

fn decode(record: &[u8]) -> crate::Result<&[u8]> {
    if record.is_empty() || record.len() > MAX_RECORD_BYTES {
        return Err("Text cache record size rejected".into());
    }
    if !record.starts_with(MAGIC) {
        // Existing Java cache entries contain the original verified body.
        return Ok(record);
    }
    let decoded = rkyv::access::<ArchivedCacheRecord, rkyv::rancor::Error>(&record[MAGIC.len()..])
        .map_err(|_| "Invalid text cache record")?;
    let body = decoded.body.as_slice();
    if decoded.version.to_native() != VERSION
        || body.is_empty()
        || body.len() > MAX_RECORD_BYTES
    {
        return Err("Unsupported or oversized text cache record".into());
    }
    if blake3::hash(body).as_bytes() != &decoded.body_hash {
        return Err("Text cache BLAKE3 check failed".into());
    }
    Ok(body)
}

fn to_java_array(env: &JNIEnv, bytes: &[u8]) -> jbyteArray {
    env.byte_array_from_slice(bytes)
        .map(|array| array.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_CacheRecordCodec_encodeNative(
    mut env: JNIEnv,
    _: JClass,
    data: JByteArray,
) -> jbyteArray {
    if data.as_raw().is_null() {
        let _ = env.throw_new(
            "java/lang/IllegalArgumentException",
            "Text cache body is null",
        );
        return std::ptr::null_mut();
    }
    let length = match env.get_array_length(&data) {
        Ok(length) => length as usize,
        Err(_) => return std::ptr::null_mut(),
    };
    if length == 0 || length > MAX_RECORD_BYTES {
        let _ = env.throw_new(
            "java/lang/IllegalArgumentException",
            "Text cache body size rejected",
        );
        return std::ptr::null_mut();
    }
    let bytes = match env.convert_byte_array(data) {
        Ok(bytes) => bytes,
        Err(_) => return std::ptr::null_mut(),
    };
    match encode(&bytes) {
        Ok(record) => to_java_array(&env, &record),
        Err(_) => std::ptr::null_mut(),
    }
}

#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_CacheRecordCodec_decodeNative(
    env: JNIEnv,
    _: JClass,
    record: JByteArray,
) -> jbyteArray {
    if record.as_raw().is_null() {
        return std::ptr::null_mut();
    }
    let length = match env.get_array_length(&record) {
        Ok(length) => length as usize,
        Err(_) => return std::ptr::null_mut(),
    };
    if length == 0 || length > MAX_RECORD_BYTES {
        return std::ptr::null_mut();
    }
    let bytes = match env.convert_byte_array(record) {
        Ok(bytes) => bytes,
        Err(_) => return std::ptr::null_mut(),
    };
    match decode(&bytes) {
        Ok(body) => to_java_array(&env, body),
        Err(_) => std::ptr::null_mut(),
    }
}
