package com.bayfitt.reader.gpu;

import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.io.EOFException;
import java.io.IOException;
import java.io.InputStream;
import java.net.HttpURLConnection;
import java.net.ProtocolException;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.util.Map;
import java.util.TreeMap;

/** Adapts the native WireGuard HTTP response to the existing reader API. */
class ReaderLocalConnection extends HttpURLConnection {
    private static final int MAX_HEADER_BYTES = 64 * 1024;
    private static final int MAX_HEADER_COUNT = 64;
    private final WireReaderAccess access;
    private final WireReaderAccess.Settings selected;
    private final String path;
    final boolean prefetch;
    private final Map<String, String> requestHeaders = new TreeMap<>(String.CASE_INSENSITIVE_ORDER);
    private final Map<String, String> responseHeaders = new TreeMap<>(String.CASE_INSENSITIVE_ORDER);
    private volatile boolean closed;
    private InputStream input;

    ReaderLocalConnection(WireReaderAccess access, WireReaderAccess.Settings selected, URL url) {
        this(access, selected, url, false);
    }

    ReaderLocalConnection(WireReaderAccess access, WireReaderAccess.Settings selected, URL url,
                          boolean prefetch) {
        super(url);
        this.prefetch = prefetch;
        this.access = access;
        this.selected = selected;
        this.path = url.getFile();
    }

    @Override public void setRequestProperty(String name, String value) {
        if (connected) throw new IllegalStateException("Request already sent");
        if (!name.matches("[A-Za-z-]+") || value.indexOf('\r') >= 0 || value.indexOf('\n') >= 0) {
            throw new IllegalArgumentException("Invalid reader request header");
        }
        requestHeaders.put(name, value);
    }

    @Override public void connect() throws IOException {
        if (connected) return;
        if (!"GET".equalsIgnoreCase(method)) throw new ProtocolException("Reader requests must use GET");
        if (path.isEmpty() || path.charAt(0) != '/' || path.length() > 16_384
                || path.indexOf('#') >= 0 || path.indexOf('\\') >= 0) {
            throw new ProtocolException("Invalid reader request path");
        }
        if (closed) throw new IOException("Request canceled");
        byte[] response = access.request(selected, path, this);
        if (closed) throw new IOException("Request canceled");
        parseResponse(response);
        connected = true;
    }

    private void parseResponse(byte[] response) throws IOException {
        int boundary = headerBoundary(response);
        if (boundary < 0 || boundary > MAX_HEADER_BYTES) throw new IOException("Invalid reader response headers");
        int lineEnd = indexOf(response, 0, boundary, (byte) '\r', (byte) '\n');
        if (lineEnd < 0) throw new IOException("Invalid reader response status");
        String statusLine = new String(response, 0, lineEnd, StandardCharsets.ISO_8859_1);
        if (!statusLine.matches("HTTP/1\\.[01] [0-9]{3}( .*)?")) {
            throw new IOException("Invalid reader response status");
        }
        responseCode = Integer.parseInt(statusLine.substring(9, 12));
        responseMessage = statusLine.length() > 13 ? statusLine.substring(13) : "";

        int start = lineEnd + 2;
        int count = 0;
        boolean contentLengthSeen = false;
        while (start < boundary) {
            if (++count > MAX_HEADER_COUNT) throw new IOException("Reader response headers are too large");
            // The first CRLF of CRLFCRLF terminates the last header.
            // indexOf uses an exclusive upper bound.
            lineEnd = indexOf(response, start, boundary + 2, (byte) '\r', (byte) '\n');
            if (lineEnd < 0) throw new IOException("Invalid reader response header");
            String line = new String(response, start, lineEnd - start, StandardCharsets.ISO_8859_1);
            int separator = line.indexOf(':');
            if (separator <= 0 || !line.substring(0, separator).matches("[A-Za-z0-9-]+")) {
                throw new IOException("Invalid reader response header");
            }
            String name = line.substring(0, separator);
            String value = line.substring(separator + 1).trim();
            if (name.equalsIgnoreCase("transfer-encoding")) {
                throw new IOException("Unsupported reader response encoding");
            }
            if (name.equalsIgnoreCase("content-length")) {
                if (contentLengthSeen) throw new IOException("Duplicate reader content length");
                contentLengthSeen = true;
            }
            responseHeaders.put(name, value);
            start = lineEnd + 2;
        }
        if (!contentLengthSeen) throw new IOException("Reader response length is missing");
        final long length;
        try {
            String rawLength = responseHeaders.get("Content-Length");
            if (!rawLength.matches("[0-9]+")) throw new IOException("Invalid reader response length");
            length = Long.parseLong(rawLength);
        } catch (NumberFormatException invalid) {
            throw new IOException("Invalid reader response length", invalid);
        }
        int bodyStart = boundary + 4;
        if (length < 0 || length != response.length - bodyStart) {
            throw new EOFException("Reader response length differs from its body");
        }
        input = new ByteArrayInputStream(response, bodyStart, (int) length);
    }

    private static int headerBoundary(byte[] bytes) {
        for (int i = 0; i + 3 < bytes.length && i < MAX_HEADER_BYTES; i++) {
            if (bytes[i] == '\r' && bytes[i + 1] == '\n'
                    && bytes[i + 2] == '\r' && bytes[i + 3] == '\n') return i;
        }
        return -1;
    }

    private static int indexOf(byte[] bytes, int start, int end, byte first, byte second) {
        for (int i = start; i + 1 < end; i++) {
            if (bytes[i] == first && bytes[i + 1] == second) return i;
        }
        return -1;
    }

    @Override public int getResponseCode() throws IOException { connect(); return responseCode; }
    @Override public InputStream getInputStream() throws IOException { connect(); return input; }
    @Override public String getHeaderField(String name) { return responseHeaders.get(name); }
    boolean canceled() { return closed; }
    @Override public void disconnect() { closed = true; input = null; }
    @Override public boolean usingProxy() { return false; }
}
