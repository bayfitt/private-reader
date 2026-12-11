package com.bayfitt.reader.gpu;

import android.net.LocalSocket;
import android.net.LocalSocketAddress;
import java.io.BufferedInputStream;
import java.io.ByteArrayOutputStream;
import java.io.EOFException;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.util.Map;
import java.util.TreeMap;

/** Adapts the Java catalog reader to the app-private socket of the Rust transport. */
class ReaderLocalConnection extends HttpURLConnection {
    private final String path;
    private final File socket;
    private final Map<String, String> requestHeaders = new TreeMap<>(String.CASE_INSENSITIVE_ORDER);
    private final Map<String, String> responseHeaders = new TreeMap<>(String.CASE_INSENSITIVE_ORDER);
    private volatile boolean closed;
    private volatile LocalSocket channel;
    private BufferedInputStream input;

    ReaderLocalConnection(URL url, File socket) {
        super(url);
        this.path = url.getFile();
        this.socket = socket;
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
        LocalSocket pipe = new LocalSocket();
        channel = pipe;
        try {
            if (closed) throw new IOException("Request canceled");
            pipe.connect(new LocalSocketAddress(socket.getAbsolutePath(), LocalSocketAddress.Namespace.FILESYSTEM));
            pipe.setSoTimeout(getReadTimeout());
            OutputStream output = pipe.getOutputStream();
            StringBuilder headers = new StringBuilder(method).append(' ').append(path)
                    .append(" HTTP/1.0\r\nHost: reader\r\nConnection: close\r\nContent-Length: 0\r\n");
            for (Map.Entry<String, String> header : requestHeaders.entrySet()) {
                headers.append(header.getKey()).append(": ").append(header.getValue()).append("\r\n");
            }
            headers.append("\r\n");
            output.write(headers.toString().getBytes(StandardCharsets.US_ASCII));
            output.flush();
            input = new BufferedInputStream(pipe.getInputStream());
            String status = line(input);
            if (!status.matches("HTTP/1\\.[01] [0-9]{3} .*")) throw new IOException("Invalid reader response");
            responseCode = Integer.parseInt(status.substring(9, 12));
            for (int i = 0; i < 64; i++) {
                String header = line(input);
                if (header.isEmpty()) {
                    connected = true;
                    return;
                }
                int separator = header.indexOf(':');
                if (separator <= 0) throw new IOException("Invalid reader response header");
                responseHeaders.put(header.substring(0, separator), header.substring(separator + 1).trim());
            }
            throw new IOException("Reader response headers are too large");
        } catch (IOException | RuntimeException e) {
            disconnect();
            throw e;
        }
    }

    private static String line(InputStream input) throws IOException {
        ByteArrayOutputStream line = new ByteArrayOutputStream();
        for (int count = 0; count < 8192; count++) {
            int next = input.read();
            if (next < 0) throw new EOFException("Reader connection closed");
            if (next == '\n') return new String(line.toByteArray(), StandardCharsets.ISO_8859_1);
            if (next != '\r') line.write(next);
        }
        throw new IOException("Reader response header is too large");
    }

    @Override public int getResponseCode() throws IOException { connect(); return responseCode; }
    @Override public InputStream getInputStream() throws IOException { connect(); return input; }
    @Override public String getHeaderField(String name) { return responseHeaders.get(name); }
    @Override public boolean usingProxy() { return false; }

    @Override public void disconnect() {
        closed = true;
        LocalSocket pipe = channel;
        if (pipe != null) {
            try { pipe.close(); } catch (IOException ignored) {}
        }
    }
}
