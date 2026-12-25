package com.bayfitt.reader.gpu;

import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;

public final class ReaderLocalConnectionTest {
    private static int assertions;

    private static void check(boolean condition, String message) {
        assertions++;
        if (!condition) throw new AssertionError(message);
    }

    private interface CheckedAction { void run() throws IOException; }

    private static void rejects(CheckedAction action, String message) {
        assertions++;
        try {
            action.run();
            throw new AssertionError(message);
        } catch (IOException expected) {
            // The malformed or unsupported route response was rejected.
        }
    }

    private static byte[] response(int status, String contentType, byte[] body) {
        byte[] header = ("HTTP/1.1 " + status + (status == 200 ? " OK" : " Not Found")
                + "\r\nContent-Type: " + contentType
                + "\r\nContent-Length: " + body.length
                + "\r\nConnection: close\r\n\r\n").getBytes(StandardCharsets.ISO_8859_1);
        byte[] frame = Arrays.copyOf(header, header.length + body.length);
        System.arraycopy(body, 0, frame, header.length, body.length);
        return frame;
    }

    public static void main(String[] args) throws Exception {
        byte[] signed = new byte[69];
        System.arraycopy("PRC1".getBytes(StandardCharsets.US_ASCII), 0, signed, 0, 4);
        signed[4] = 38;
        byte[] http = response(200, "application/octet-stream", signed);
        byte[] extracted = ReaderLocalConnection.extractSignedRouteProfile(http);
        check(Arrays.equals(signed, extracted),
                "route refresh passes only the opaque signed body to native verification");
        check(!Arrays.equals(http, extracted), "HTTP headers are not passed to native verification");
        rejects(() -> ReaderLocalConnection.extractSignedRouteProfile(signed),
                "raw signed bytes without an HTTP response frame are rejected");
        check(ReaderLocalConnection.extractSignedRouteProfile(
                        response(404, "application/octet-stream", new byte[0])) == null,
                "an older server without the optional route endpoint is tolerated");
        rejects(() -> ReaderLocalConnection.extractSignedRouteProfile(
                        response(200, "text/plain", signed)), "route profile requires binary media type");
        rejects(() -> ReaderLocalConnection.extractSignedRouteProfile(
                        response(200, "application/octet-stream", new byte[2049])),
                "route profile is capped at the native protocol frame limit");

        byte[] duplicateLength = ("HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\n"
                + "Content-Length: 1\r\nContent-Length: 1\r\n\r\na").getBytes(StandardCharsets.ISO_8859_1);
        rejects(() -> ReaderLocalConnection.extractSignedRouteProfile(duplicateLength),
                "ambiguous response lengths are rejected");
        byte[] duplicateType = ("HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\n"
                + "Content-Type: application/octet-stream\r\nContent-Length: 69\r\n\r\n")
                .getBytes(StandardCharsets.ISO_8859_1);
        duplicateType = Arrays.copyOf(duplicateType, duplicateType.length + signed.length);
        System.arraycopy(signed, 0, duplicateType, duplicateType.length - signed.length, signed.length);
        final byte[] ambiguousType = duplicateType;
        rejects(() -> ReaderLocalConnection.extractSignedRouteProfile(ambiguousType),
                "duplicate media types are rejected");

        System.out.println("Reader local connection assertions passed: " + assertions);
    }
}
