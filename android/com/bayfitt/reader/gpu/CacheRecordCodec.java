package com.bayfitt.reader.gpu;

import java.io.IOException;

/** Versioned native encoding for the existing bounded TextCache files. */
final class CacheRecordCodec implements TextCache.Codec {
    static final CacheRecordCodec INSTANCE = new CacheRecordCodec();

    private CacheRecordCodec() {}

    @Override public byte[] encode(byte[] data) throws IOException {
        if (data == null || data.length == 0 || data.length > TextCache.MAX_RECORD) {
            throw new IOException("Text cache body size rejected");
        }
        byte[] record = encodeNative(data);
        if (record == null || record.length == 0 || record.length > TextCache.MAX_RECORD) {
            throw new IOException("Text cache record could not be encoded");
        }
        return record;
    }

    @Override public byte[] decode(byte[] record) throws IOException {
        if (record == null || record.length == 0 || record.length > TextCache.MAX_RECORD) {
            throw new IOException("Text cache record size rejected");
        }
        byte[] data = decodeNative(record);
        if (data == null || data.length == 0 || data.length > TextCache.MAX_RECORD) {
            throw new IOException("Text cache record is invalid");
        }
        return data;
    }

    private static native byte[] encodeNative(byte[] data);
    private static native byte[] decodeNative(byte[] record);
}
