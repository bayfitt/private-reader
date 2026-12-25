package com.bayfitt.reader.gpu;

public final class ConnectionDiagnosticsFormatterTest {
    private static int assertions;

    private static void check(boolean condition, String message) {
        assertions++;
        if (!condition) throw new AssertionError(message);
    }

    private static ReaderConnectionStatus.Snapshot snapshot(
            String[] labels, int[] progress, long[] elapsed, String[] log, boolean cached) {
        return new ReaderConnectionStatus.Snapshot(labels, progress, elapsed, log, cached);
    }

    private static ConnectionDiagnosticsFormatter.Network network(
            String type, String underneath, boolean ipv4Default, boolean ipv6Default) {
        return new ConnectionDiagnosticsFormatter.Network(type, underneath,
                new ConnectionDiagnosticsFormatter.Family(ipv4Default, 1, 0, 4, 1),
                new ConnectionDiagnosticsFormatter.Family(ipv6Default, 2, 1, 1, 0),
                true, false, false, false);
    }

    public static void main(String[] args) {
        String[] labels = {"Connected", "Approved", "Loading verified catalog"};
        int[] progress = {ReaderConnectionStatus.COMPLETE, ReaderConnectionStatus.COMPLETE,
                ReaderConnectionStatus.WORKING};
        long[] elapsed = {1_250, 80, 10_500};
        String[] events = new String[14];
        for (int i = 0; i < events.length; i++) {
            events[i] = String.format(java.util.Locale.ROOT, "%5.1fs  Connection · Connected", (double) i);
        }
        events[4] = String.format(java.util.Locale.ROOT, "%5.1fs  Opened saved catalog", 4.0);

        String diagnostics = ConnectionDiagnosticsFormatter.format(
                snapshot(labels, progress, elapsed, events, false),
                "2026-12-13T15:00:00Z", "0.6.9", 29, "paired private WireGuard",
                network("Wi-Fi", "", true, false),
                "connected", 35,
                new String[]{"+31ms Android default network changed Wi-Fi, Internet=yes, validated=yes, "
                        + "captive portal=no, NAT64=no, IPv4 default=yes, addresses=1, link-local=0, "
                        + "other routes=4, special routes=1, IPv6 default=no, addresses=2, link-local=1, "
                        + "other routes=1, special routes=0"},
                "+32ms Signed routes · IPv6=true IPv4=false"
                + "\n+61ms Direct WireGuard · IPv6 UDP · new lease · Tor off"
                + "\n+66ms Connection stage · direct UDP handshake started"
                + "\n+68ms Connection stage · direct UDP handshake completed · 2 ms"
                + "\n+73ms Enrollment status · enrolled"
                + "\n+92ms WireGuard HTTP 200 · 222 bytes · 36 ms"
                + "\n+105ms Tor wake · DirectTimeout"
                + "\n+207ms Tor wake · RelayAfterTimeout"
                + "\n+315ms Tor wake · host=10.0.0.5");
        check(diagnostics.contains("Tor wake · DirectTimeout")
                && diagnostics.contains("Tor wake · RelayAfterTimeout"),
                "a route refresh and a relay data path have distinct reasons");
        check(!diagnostics.contains("10.0.0.5"), "Tor wake events reject raw network details");
        check(diagnostics.contains("Private Reader app log"), "app log header included");
        check(diagnostics.contains("App version: 0.6.9 (29)"), "app version included");
        check(diagnostics.contains("Server mode: paired private WireGuard"), "paired mode included");
        check(diagnostics.contains("Active network: Wi-Fi"), "network type included");
        check(diagnostics.contains("IPv4 default route: yes"), "IPv4 route included");
        check(diagnostics.contains("IPv6 default route: no"), "IPv6 route included");
        check(diagnostics.contains("Android API: 35") &&
                diagnostics.contains("Active link IPv6: default=no, addresses=2, link-local=1"),
                "explicit Android API and link details included");
        check(diagnostics.contains("+31ms Android default network changed · Wi-Fi, Internet=yes")
                && diagnostics.contains("special routes=0"),
                "Android connection-time event included");
        check(diagnostics.contains("Signed routes · IPv6=true IPv4=false")
                && diagnostics.contains("Direct WireGuard · IPv6 UDP · new lease · Tor off")
                && diagnostics.contains("WireGuard HTTP 200 · 222 bytes · 36 ms"),
                "allowlisted native WireGuard events included");
        check(diagnostics.contains("Enrollment status: enrolled")
                && diagnostics.contains("+73ms Enrollment status · enrolled"),
                "safe enrollment status summary and native event included");
        check(diagnostics.contains("+66ms Connection stage · direct UDP handshake started")
                && diagnostics.contains("+68ms Connection stage · direct UDP handshake completed · 2 ms"),
                "safe native connection stage events included");
        check(diagnostics.contains("Native route: connected"),
                "allowlisted native route included");
        check(diagnostics.contains("Connection: Connected (complete, 1.3 s)"),
                "stage and elapsed time included");
        check(diagnostics.contains("Device access: Approved (complete"), "authorization stage included");
        check(diagnostics.contains("Catalog result: live refresh in progress"), "catalog status included");
        check(diagnostics.contains("Saved catalog opened this session: no"), "cache marker included");
        check(!diagnostics.contains("  0.0s  Connection") && !diagnostics.contains("  1.0s  Connection"),
                "oldest events outside the 12-entry bound omitted");
        check(diagnostics.contains("  2.0s  Connection · Connected")
                && diagnostics.contains(" 13.0s  Connection · Connected"),
                "all latest 12 events included");
        check(diagnostics.contains("  4.0s  Opened saved catalog"), "cache-open event preserved");

        String routeAndRequestStatuses = ConnectionDiagnosticsFormatter.format(
                snapshot(new String[]{"Direct WireGuard · IPv6 UDP · new lease · Tor off",
                                "Approved", "Loading verified catalog"},
                        new int[]{ReaderConnectionStatus.COMPLETE, ReaderConnectionStatus.COMPLETE,
                                ReaderConnectionStatus.WORKING},
                        new long[]{0, 80, 10_500},
                        new String[]{"  1.0s  Connection · Direct WireGuard · IPv6 UDP · new lease · Tor off",
                                "  2.0s  Connection · Requesting library data",
                                "  3.0s  Connection · Requesting server PDF"}, false),
                "time", "0.7.1", 34, "paired private WireGuard", network("Wi-Fi", "", true, false),
                "connected", 35, null, null);
        check(routeAndRequestStatuses.contains(
                        "Connection: Direct WireGuard · IPv6 UDP · new lease · Tor off (complete)"),
                "successful route status is preserved");
        check(routeAndRequestStatuses.contains("Connection · Requesting library data")
                        && routeAndRequestStatuses.contains("Connection · Requesting server PDF"),
                "current request statuses are preserved in recent events");
        check(routeAndRequestStatuses.contains("Enrollment status: unknown"),
                "missing native enrollment status is explicitly unknown");

        String routeRefreshEvents = ConnectionDiagnosticsFormatter.format(null, "time", "0.7.1", 35,
                "paired private WireGuard", network("Wi-Fi", "", true, false), "", 35,
                new String[]{"+10ms Signed relay configuration refreshed",
                        "+11ms Signed relay configuration unavailable",
                        "+12ms Signed relay configuration rejected"}, null);
        check(routeRefreshEvents.contains("Signed relay configuration refreshed")
                        && routeRefreshEvents.contains("Signed relay configuration unavailable")
                        && routeRefreshEvents.contains("Signed relay configuration rejected"),
                "route refresh outcomes are shown without exposing profile bytes");

        String[] activeRouteStatuses = {
                "Recovering the direct route over Nostr",
                "Nostr could not restore the direct route",
                "Connecting to an encrypted DERP relay",
                "DERP relay unavailable",
                "Tor route refresh · device already enrolled",
                "Direct WireGuard · IPv4 UDP · cached lease · Tor off",
                "Direct WireGuard · IPv6 UDP · new lease · Tor off",
                "Tor WireGuard relay · same signed hub membership · Tor active",
                "DERP WireGuard relay · cached hub membership · Tor off"
        };
        for (String route : activeRouteStatuses) {
            String activeRoute = ConnectionDiagnosticsFormatter.format(
                    snapshot(new String[]{route, "Waiting", "Waiting"},
                                    new int[]{ReaderConnectionStatus.WORKING,
                                            ReaderConnectionStatus.WAITING,
                                            ReaderConnectionStatus.WAITING},
                                    new long[]{1_250, 0, 0},
                                    new String[]{"  0.1s  Connection · " + route}, false),
                    "time", "0.7.1", 35, "paired private WireGuard",
                    network("Wi-Fi", "", true, false), route, 35, null, null);
            check(activeRoute.contains("Connection: " + route + " (working, 1.3 s)")
                            && activeRoute.contains("Connection · " + route),
                    "active route status and event remain visible: " + route);
        }

        String cachedFailure = ConnectionDiagnosticsFormatter.format(
                snapshot(labels, new int[]{ReaderConnectionStatus.COMPLETE,
                        ReaderConnectionStatus.COMPLETE, ReaderConnectionStatus.FAILED},
                        elapsed, events, true), "time", "0.6.9", 29,
                "paired manual endpoint",
                new ConnectionDiagnosticsFormatter.Network("VPN", "Wi-Fi, Cellular, private-name",
                        null, null, true, false, null, null),
                "Mainline DHT", 30, null, null);
        check(cachedFailure.contains("Catalog result: live catalog failed"), "failed live result included");
        check(cachedFailure.contains("Saved catalog opened this session: yes"), "saved-cache marker included");
        check(cachedFailure.contains("IPv4 default route: unknown"), "unknown route stays explicit");
        check(cachedFailure.contains("Android-reported VPN transports: Wi-Fi, Cellular")
                && !cachedFailure.contains("private-name"), "reported VPN transports are allowlisted");

        String sanitized = ConnectionDiagnosticsFormatter.format(
                snapshot(new String[]{"Connected\nsecret"}, new int[]{ReaderConnectionStatus.COMPLETE},
                        new long[]{1}, new String[]{"safe event"}, false), "time", "0.6.9", 29,
                "https://private.example:443", network("https://private.example:443", "", true, true),
                "secret endpoint ticket", 35,
                new String[]{"+2ms iface=10.1.4.4",
                        "+3ms Android default network changed Wi-Fi, Internet=yes, validated=yes, "
                                + "captive portal=no, NAT64=no, IPv4 default=yes, addresses=1, link-local=0, "
                                + "other routes=4, special routes=1, IPv6 default=no, addresses=2, link-local=1, "
                                + "other routes=1, special routes=0, address=10.1.4.4"},
                "+10ms ticket=DAWUs3lOAkvxf6WwsiNm_UN6bVNLdT2xes82pwJXpjEA\n"
                +"+11ms server=2001:db8::1\n+12ms race=2 LAN reply candidates=0");
        check(sanitized.contains("Server mode: unknown"), "unknown mode is not copied");
        check(sanitized.contains("Active network: Unknown"), "unknown network string is not copied");
        check(!sanitized.contains("Native route:") && !sanitized.contains("secret"),
                "unrecognized native hint and multiline data are excluded");
        check(!sanitized.contains("10.1.4.4") && !sanitized.contains("2001:db8")
                && !sanitized.contains("DAWUs3lO") && !sanitized.contains("LAN reply candidates=0")
                && sanitized.contains("Enrollment status: unknown")
                && sanitized.contains("Android default network changed · network summary omitted")
                && occurrences(sanitized, "Event omitted (unrecognized detail)") == 4,
                "trace allowlists exclude raw addresses, opaque keys, and unknown details");

        String[] enrollmentStatuses = {"enrolled", "not enrolled", "pending", "expired", "rejected", "unknown"};
        for (String status : enrollmentStatuses) {
            String statusLog = ConnectionDiagnosticsFormatter.format(null, "time", "0.7.1", 35,
                    "paired private WireGuard", network("Wi-Fi", "", true, false), "", 35,
                    null, "+12ms Enrollment status · " + status);
            check(statusLog.contains("Enrollment status: " + status)
                            && statusLog.contains("+12ms Enrollment status · " + status),
                    "fixed enrollment status is accepted: " + status);
        }
        String untrustedEnrollment = ConnectionDiagnosticsFormatter.format(null, "time", "0.7.1", 35,
                "paired private WireGuard", network("Wi-Fi", "", true, false), "", 35,
                null, "+11ms Enrollment status · enrolled"
                        + "\n+12ms Enrollment status · enrolled invite=private-reader:4:invite:secret"
                        + "\n+13ms private-key=secret");
        check(untrustedEnrollment.contains("Enrollment status: unknown")
                        && !untrustedEnrollment.contains("private-reader:4:invite:secret")
                        && !untrustedEnrollment.contains("private-key=secret")
                        && occurrences(untrustedEnrollment, "Event omitted (unrecognized detail)") == 2,
                "unknown enrollment details and credentials are omitted");
        String[] safeConnectionStages = {
                "Connection stage · cached UDP handshake started",
                "Connection stage · Tor registration started",
                "Connection stage · Tor route refresh started",
                "Connection stage · direct UDP handshake started",
                "Connection stage · Tor relay authorization started",
                "Connection stage · Nostr route recovery started",
                "Connection stage · DERP WireGuard handshake started",
                "Connection stage · cached UDP handshake completed · 27 ms",
                "Connection stage · cached UDP handshake unavailable · 31 ms",
                "Connection stage · Tor registration completed · 38 ms",
                "Connection stage · Tor registration failed · 41 ms",
                "Connection stage · Tor route refresh completed · 42 ms",
                "Connection stage · Tor route refresh unavailable · 43 ms",
                "Connection stage · Tor route refresh failed · 44 ms",
                "Connection stage · direct UDP handshake completed · 45 ms",
                "Connection stage · direct UDP handshake timed out · 49 ms",
                "Connection stage · direct UDP handshake unavailable · 53 ms",
                "Connection stage · WireGuard key refresh completed · 105 ms",
                "Connection stage · Existing WireGuard path check failed · 1801 ms",
                "Connection stage · Nostr restored direct WireGuard · 18 ms",
                "Connection stage · Nostr route recovery unavailable · 19 ms",
                "Connection stage · DERP WireGuard handshake completed · 20 ms",
                "Connection stage · DERP WireGuard handshake unavailable · 21 ms",
                "Connection stage · Tor relay connected · 57 ms",
                "Connection stage · Tor relay timed out · 61 ms",
                "Connection stage · Tor relay authorization rejected · 65 ms",
                "Connection stage · Tor relay unavailable · 69 ms",
                "Connection stage · in-tunnel TCP connected · 10 ms",
                "Connection stage · HTTP first response byte · 25 ms",
                "Connection stage · HTTP response complete · 57 ms",
                "Connection stage · HTTP request failed · 73 ms"
        };
        for (String stage : safeConnectionStages) {
            String stageLog = ConnectionDiagnosticsFormatter.format(null, "time", "0.7.1", 35,
                    "paired private WireGuard", network("Wi-Fi", "", true, false), "", 35,
                    null, "+21ms " + stage);
            check(stageLog.contains("+21ms " + stage), "fixed native stage is accepted: " + stage);
        }
        String unsafeStages = ConnectionDiagnosticsFormatter.format(null, "time", "0.7.1", 35,
                "paired private WireGuard", network("Wi-Fi", "", true, false), "", 35,
                null, "+1ms Connection stage · HTTP request failed · 12 ms request=/private"
                        + "\n+2ms Connection stage · HTTP request failed · 999999999 ms"
                        + "\n+3ms Connection stage · HTTP request failed · -1 ms");
        check(!unsafeStages.contains("request=/private")
                        && occurrences(unsafeStages, "Event omitted (unrecognized detail)") == 3,
                "native stage traces omit private details and out-of-range durations");
        check(ConnectionDiagnosticsFormatter.safeNativeStageHint("direct IPv4").equals("direct IPv4"),
                "known route hint accepted");
        check(ConnectionDiagnosticsFormatter.safeNativeStageHint("address=192.0.2.1").isEmpty(),
                "unknown native detail rejected");

        String[] largeEvents = new String[30];
        StringBuilder longEvent = new StringBuilder();
        for (int i = 0; i < 1000; i++) longEvent.append('x');
        for (int i = 0; i < largeEvents.length; i++) largeEvents[i] = i + " " + longEvent;
        StringBuilder manyTraceEvents = new StringBuilder();
        String words = "Packet handshakes and verified routes with elapsed time and known diagnostic outcome ";
        for (int i = 0; i < 130; i++) manyTraceEvents.append("+").append(i)
                .append("ms ").append(words).append(words).append("dial=").append(i).append('\n');
        String bounded = ConnectionDiagnosticsFormatter.format(
                snapshot(labels, progress, elapsed, largeEvents, false), "time", "0.6.9", 29,
                "paired automatic discovery", network("Cellular", "", false, true),
                "failed", 35, null, manyTraceEvents.toString());
        check(bounded.length() <= 16_384 && bounded.contains("Earlier events omitted.")
                && !bounded.contains("dial=129") && !bounded.contains("dial=0"),
                "copied output remains bounded and rejects unknown trace detail");
        check(!bounded.contains(longEvent.toString())
                && occurrences(bounded, "Connection event omitted (unrecognized status)") == 12
                && occurrences(bounded, "Event omitted (unrecognized detail)") == 96,
                "unrecognized events are redacted and kept within the trace and status bounds");

        // An ordinary chapter load can fan out to several authenticated HTTP
        // requests. It should never manufacture another connection transition.
        ReaderConnectionStatus session = new ReaderConnectionStatus();
        final int[] notices = {0};
        session.observe(() -> notices[0]++);
        String route = "Direct WireGuard · IPv4 UDP · cached lease · Tor off";
        session.update(ReaderConnectionStatus.Step.CONNECT, route, ReaderConnectionStatus.COMPLETE);
        check(session.connected(), "wire tunnel reported as ready");
        StringBuilder reused = new StringBuilder("+0ms Cached WireGuard handshake complete");
        for (int i = 0; i < 42; ++i) {
            session.update(ReaderConnectionStatus.Step.CONNECT, route, ReaderConnectionStatus.COMPLETE);
            reused.append("\n+").append(235900 + i * 100).append("ms WireGuard HTTP 200 · 125 bytes · 81 ms");
        }
        check(notices[0] == 1 && session.snapshot().log.length == 1,
                "reused tunnel does not refresh UI or crowd out the real connection event");
        String realBurst = ConnectionDiagnosticsFormatter.format(session.snapshot(), "time",
                "0.7.2", 35, "paired private WireGuard", network("VPN", "Wi-Fi", false, false),
                route, 35, new String[]{"+72175ms Android default network blocked for Reader=yes",
                        "+153728ms Android default network blocked for Reader=no"}, reused.toString());
        check(occurrences(realBurst,"WireGuard HTTP 200") == 42
                && occurrences(realBurst,"Cached WireGuard handshake complete") == 1
                && !realBurst.contains("omitted"), "burst is readable and identifies just one handshake");
        session.observe(null);
        session.update(ReaderConnectionStatus.Step.CONNECT, "Server unavailable", ReaderConnectionStatus.FAILED);
        check(!session.connected() && notices[0] == 1, "stopped observer has no further UI work");
        System.out.println("Connection diagnostics formatter assertions passed: " + assertions);
    }

    private static int occurrences(String text, String needle) {
        int count = 0, at = 0;
        while ((at = text.indexOf(needle, at)) >= 0) { count++; at += needle.length(); }
        return count;
    }
}
