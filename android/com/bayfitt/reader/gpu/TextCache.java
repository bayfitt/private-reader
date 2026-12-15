package com.bayfitt.reader.gpu;

import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.StandardCopyOption;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.Arrays;
import java.util.Comparator;

final class TextCache {
    static final int DEFAULT_MIB = 256;
    static final int MAX_MIB = 16384;
    static final int MAX_RECORD = 24_000_000;
    private final File directory;
    private final Codec codec;
    private long limit;
    private long revision;

    interface Fetch {
        byte[] get() throws Exception;
    }

    interface Verify {
        void check(byte[] data) throws Exception;
    }

    interface Codec {
        byte[] encode(byte[] data) throws Exception;
        byte[] decode(byte[] record) throws Exception;
    }

    TextCache(File directory, int mib) {
        this(directory, mib, null);
    }

    TextCache(File directory, int mib, Codec codec) {
        this.directory = directory;
        this.codec = codec;
        setLimit(mib);
    }

    static int limitMiB(int value) {
        return Math.max(0, Math.min(MAX_MIB, value));
    }

    synchronized void setLimit(int mib) {
        limit = limitMiB(mib) * 1024L * 1024L;
        prune();
    }

    synchronized long size() {
        return Arrays.stream(entries()).mapToLong(File::length).sum();
    }

    synchronized void clear() {
        revision++;
        for (File item : entries()) {
            item.delete();
        }
    }

    // Returns a fresh body but leaves a previous verified copy in place if the request fails.
    byte[] refresh(String identity, Fetch fetch, Verify verify) throws Exception {
        return get(identity, fetch, verify, false);
    }

    byte[] cached(String identity, Verify verify) throws Exception {
        return get(identity, null, verify, true);
    }

    byte[] get(String identity, Fetch fetch, Verify verify) throws Exception {
        return get(identity, fetch, verify, true);
    }

    private byte[] get(String identity, Fetch fetch, Verify verify, boolean reuse) throws Exception {
        File file = new File(directory, hash(identity) + ".bin");
        final long began;
        final byte[] cached;
        synchronized (this) {
            began = revision;
            cached = reuse ? read(file) : null;
        }
        if (cached != null) {
            try {
                verify.check(cached);
                return cached;
            } catch (Exception badCacheEntry) {
                synchronized (this) {
                    if (revision == began) file.delete();
                }
            }
        }
        if (fetch == null) return null;
        byte[] data = fetch.get();
        verify.check(data);
        synchronized (this) {
            if (revision == began) write(file, data);
        }
        return data;
    }

    private static String hash(String identity) {
        try {
            byte[] bytes = MessageDigest.getInstance("SHA-256").digest(identity.getBytes(StandardCharsets.UTF_8));
            StringBuilder key = new StringBuilder(64);
            for (byte b : bytes) key.append(Character.forDigit((b >>> 4) & 15, 16)).append(Character.forDigit(b & 15, 16));
            return key.toString();
        } catch (NoSuchAlgorithmException impossible) {
            throw new IllegalStateException(impossible);
        }
    }

    private File[] entries() {
        File[] found = directory.listFiles((dir, name) -> name.matches("[a-f0-9]{64}\\.bin"));
        return found == null ? new File[0] : found;
    }

    private byte[] read(File file) {
        long length = file.length();
        if (limit == 0 || length <= 0 || length > MAX_RECORD || length > limit) return null;
        try {
            byte[] stored = Files.readAllBytes(file.toPath());
            byte[] data;
            try {
                data = codec == null ? stored : codec.decode(stored);
            } catch (Exception invalidRecord) {
                file.delete();
                return null;
            }
            if (data == null || data.length == 0 || data.length > MAX_RECORD) {
                file.delete();
                return null;
            }
            file.setLastModified(System.currentTimeMillis());
            return data;
        } catch (IOException error) {
            return null;
        }
    }

    private void write(File file, byte[] data) {
        if (data.length == 0 || data.length > limit || data.length > MAX_RECORD) return;
        byte[] stored = data;
        if (codec != null) {
            try {
                stored = codec.encode(data);
            } catch (Exception unavailable) {
                return;
            }
        }
        if (stored == null || stored.length == 0 || stored.length > limit || stored.length > MAX_RECORD) return;
        if (!directory.isDirectory() && !directory.mkdirs()) return;
        File temp = null;
        try {
            temp = File.createTempFile("text-", ".part", directory);
            Files.write(temp.toPath(), stored);
            Files.move(temp.toPath(), file.toPath(), StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING);
            prune();
        } catch (IOException ignored) {
            // Caching is optional. A full device must still be able to read the text.
        } finally {
            if (temp != null) temp.delete();
        }
    }

    private void prune() {
        File[] files = entries();
        Arrays.sort(files, Comparator.comparingLong(File::lastModified).thenComparing(File::getName));
        long bytes = Arrays.stream(files).mapToLong(File::length).sum();
        for (File file : files) {
            if (bytes <= limit) break;
            long length = file.length();
            if (file.delete()) bytes -= length;
        }
    }
}
