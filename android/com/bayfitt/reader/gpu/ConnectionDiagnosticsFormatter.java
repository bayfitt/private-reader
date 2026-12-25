package com.bayfitt.reader.gpu;

import java.util.Locale;
import java.util.regex.Pattern;

/** Formats only the reader's bounded, app-owned connection status for user-initiated copying. */
final class ConnectionDiagnosticsFormatter {
    static final int MAX_LOG_ENTRIES = 12;
    private static final int MAX_OUTPUT_CHARS = 16_384;
    private static final int MAX_NATIVE_LOG_CHARS = 12_288;
    private static final Pattern TRACE_PREFIX = Pattern.compile("\\+([0-9]{1,16})ms (.+)");
    private static final Pattern RENDEZVOUS_EVENT = Pattern.compile(
            "UDP rendezvous · phone IPv6=(true|false) IPv4=(true|false) · hub confirmed=(true|false)");
    private static final Pattern SIGNED_ROUTES_EVENT = Pattern.compile(
            "Signed routes · IPv6=(true|false) IPv4=(true|false)");
    private static final Pattern DIRECT_ROUTE_EVENT = Pattern.compile(
            "Direct WireGuard · (IPv4|IPv6) UDP · (cached|new) lease · Tor off");
    private static final Pattern TOR_ERROR_DETAIL = Pattern.compile(
            "Tor (bootstrap|rendezvous) failed \\([A-Za-z ]{1,64}\\)");
    private static final Pattern HTTP_EVENT = Pattern.compile(
            "WireGuard HTTP ([0-9]{3}) · ([0-9]{1,9}) bytes · ([0-9]{1,9}) ms");
    private static final Pattern ENROLLMENT_STATUS_EVENT = Pattern.compile(
            "Enrollment status · (enrolled|not enrolled|pending|expired|rejected|unknown)");
    private static final Pattern CONNECTION_STAGE_STARTED_EVENT = Pattern.compile(
            "Connection stage · (?:cached UDP handshake started|Tor registration started|Tor route refresh started|"
                    + "direct UDP handshake started|Tor relay authorization started|"
                    + "Nostr route recovery started|DERP WireGuard handshake started|DERP WireGuard handshake completed)");
    private static final Pattern CONNECTION_STAGE_TIMED_EVENT = Pattern.compile(
            "Connection stage · (cached UDP handshake completed|cached UDP handshake unavailable|"
                    + "Tor registration completed|Tor registration failed|Tor route refresh completed|"
                    + "Tor route refresh unavailable|Tor route refresh failed|"
                    + "direct UDP handshake completed|direct UDP handshake timed out|"
                    + "direct UDP handshake unavailable|Tor relay connected|Tor relay timed out|"
                    + "WireGuard key refresh completed|Existing WireGuard path check failed|"
                    + "Nostr restored direct WireGuard|Nostr route recovery unavailable|"
                    + "DERP WireGuard handshake completed|DERP WireGuard handshake unavailable|"
                    + "Tor relay authorization rejected|Tor relay unavailable|in-tunnel TCP connected|"
                    + "HTTP first response byte|HTTP response complete|HTTP request failed) · "
                    + "([0-9]{1,9}) ms");

    private static final String SAFE_BOOLEAN = "(?:yes|no|unknown)";
    private static final String SAFE_COUNT = "[0-9]{1,6}";
    private static final String SAFE_ROUTES = "(?:unknown|" + SAFE_COUNT + ")";
    private static final String SAFE_FAMILY = "(?:unknown|default=" + SAFE_BOOLEAN
            + ", addresses=" + SAFE_COUNT + ", link-local=" + SAFE_COUNT
            + ", other routes=" + SAFE_COUNT + ", special routes=" + SAFE_ROUTES + ")";
    private static final String SAFE_TRANSPORT = "(?:Wi-Fi|Cellular|Ethernet|Bluetooth)";
    private static final String SAFE_TRANSPORTS = "(?:unknown|" + SAFE_TRANSPORT
            + "(?:, " + SAFE_TRANSPORT + "){0,3})";
    private static final Pattern SAFE_NETWORK_COMPACT = Pattern.compile(
            "(Wi-Fi|Cellular|Ethernet|VPN|Bluetooth|Other|No active network|Unavailable|Unknown)"
                    + "(?:, reported VPN transports=(" + SAFE_TRANSPORTS + "))?"
                    + ", Internet=" + SAFE_BOOLEAN + ", validated=" + SAFE_BOOLEAN
                    + ", captive portal=" + SAFE_BOOLEAN + ", NAT64=" + SAFE_BOOLEAN
                    + ", IPv4 " + SAFE_FAMILY + ", IPv6 " + SAFE_FAMILY);

    private static final String[] SAFE_NATIVE_TRACE_DETAILS = {
            "Recovering the direct route over Nostr", "Nostr could not restore the direct route",
            "Connecting to an encrypted DERP relay", "DERP relay unavailable",
            "Network changed. Reconnect on next request",
            "Tor wake · Enrollment", "Tor wake · LeaseMissing", "Tor wake · LeaseInvalid",
            "Tor wake · LeaseExpired", "Tor wake · LegacyRouteRefresh",
            "Tor wake · DirectTimeout", "Tor wake · DirectUnavailable",
            "Tor wake · RelayAfterTimeout", "Tor wake · RelayAfterFailure", "Tor wake · ForcedForSmoke",
            "Cached UDP route unavailable · refreshing through Tor",
            "Direct UDP handshake timed out · switching to encrypted Tor WireGuard relay",
            "Direct UDP unavailable · switching to encrypted Tor WireGuard relay",
            "Smoke mode · public UDP skipped · opening encrypted Tor WireGuard relay",
            "Tor route refresh · device already enrolled", "Starting Tor · restricted onion registration",
            "Starting Tor · signed authorization",
            "Cached lease · connecting WireGuard with Tor asleep",
            "Tor stopped · X-Wing lease verified · connecting WireGuard",
            "Cached WireGuard handshake complete",
            "Encrypted Tor WireGuard relay handshake complete",
            "Encrypted DERP WireGuard relay handshake complete",
            "WireGuard handshake complete · sealed lease saved",
            "Signed Reader profile loaded",
            "Tor address changed · ready to register",
            "Restricted Tor discovery key rejected",
            "Onion discovery key mismatch",
            "Tor discovery timed out",
            "This one-time invite has been used or rejected.",
            "X-Wing lease verification failed",
            "Reader invite expired · change Tor address",
            "Registration verified · WireGuard handshake timed out",
            "The Reader hub no longer recognizes this device.",
            "Tor WireGuard relay unavailable",
            "Tor WireGuard relay timed out",
            "Tor WireGuard fallback timed out",
            "Direct WireGuard unavailable · Tor stayed asleep",
            "Reader registration or direct connection failed",
            "Enrollment token removed from app state",
            "Tor WireGuard relay · same signed hub membership · Tor active",
            "DERP WireGuard relay · cached hub membership · Tor off",
            "Direct WireGuard recovered on the same socket", "Direct read interrupted · retrying the signed lease",
            "WireGuard connected · library request failed"
    };

    private static final String[] SAFE_ANDROID_TRACE_DETAILS = {
            "Signed relay configuration loaded", "Signed relay configuration rejected",
            "Signed relay configuration refreshed", "Signed relay configuration unavailable",
            "Native WireGuard configuration failed",
            "Native network-change notification failed",
            "Android default network notifications unavailable",
            "Offline · skipped live Reader request",
            "Offline · skipped remote print request",
            "Android default network blocked for Reader=yes",
            "Android default network blocked for Reader=no"
    };

    static final class Family {
        final boolean defaultRoute;
        final int addresses, linkLocal, otherRoutes;
        final Integer specialRoutes;

        Family(boolean defaultRoute, int addresses, int linkLocal, int otherRoutes,
               Integer specialRoutes) {
            this.defaultRoute = defaultRoute;
            this.addresses = addresses;
            this.linkLocal = linkLocal;
            this.otherRoutes = otherRoutes;
            this.specialRoutes = specialRoutes;
        }

        String summary() {
            return "default=" + route(defaultRoute) + ", addresses=" + addresses
                    + ", link-local=" + linkLocal + ", other routes=" + otherRoutes
                    + ", special routes=" + (specialRoutes == null ? "unknown" : specialRoutes);
        }
    }

    static final class Network {
        final String type, underlying;
        final Family ipv4, ipv6;
        final Boolean internet, validated, captivePortal, nat64;

        Network(String type, String underlying, Family ipv4, Family ipv6, Boolean internet,
                Boolean validated, Boolean captivePortal, Boolean nat64) {
            this.type = safeNetworkType(type);
            this.underlying = safeTransportList(underlying);
            this.ipv4 = ipv4;
            this.ipv6 = ipv6;
            this.internet = internet;
            this.validated = validated;
            this.captivePortal = captivePortal;
            this.nat64 = nat64;
        }

        String capabilities() {
            return "Internet=" + route(internet) + ", validated=" + route(validated)
                    + ", captive portal=" + route(captivePortal) + ", NAT64=" + route(nat64);
        }

        String compact() {
            return type + ("VPN".equals(type) ? ", reported VPN transports=" + underlying : "")
                    + ", " + capabilities() + ", IPv4 " + familySummary(ipv4)
                    + ", IPv6 " + familySummary(ipv6);
        }
    }

    private ConnectionDiagnosticsFormatter() {}

    static String format(ReaderConnectionStatus.Snapshot state, String copiedAtUtc,
                         String versionName, int versionCode, String mode,
                         Network network, String nativeStageHint, int androidApi,
                         String[] androidTrace, String nativeTrace) {
        StringBuilder out = new StringBuilder(1800);
        line(out, "Private Reader app log");
        line(out, "Copied: " + clean(copiedAtUtc, 48));
        line(out, "App version: " + clean(versionName, 48) + " (" + versionCode + ")");
        line(out, "Android API: " + androidApi);
        line(out, "Server mode: " + safeMode(mode));
        line(out, "Enrollment status: " + safeEnrollmentStatus(nativeTrace));
        line(out, "Android default network at copy time:");
        Network active = network == null
                ? new Network("Unknown", "", null, null, null, null, null, null) : network;
        line(out, "Active network: " + active.type);
        if ("VPN".equals(active.type)) line(out, "Android-reported VPN transports: " + active.underlying);
        line(out, "IPv4 default route: " + route(active.ipv4 == null ? null : active.ipv4.defaultRoute));
        line(out, "IPv6 default route: " + route(active.ipv6 == null ? null : active.ipv6.defaultRoute));
        line(out, "Active link IPv4: " + familySummary(active.ipv4));
        line(out, "Active link IPv6: " + familySummary(active.ipv6));
        line(out, "Active link capabilities: " + active.capabilities());
        String hint = safeNativeStageHint(nativeStageHint);
        if (!hint.isEmpty()) line(out, "Native route: " + hint);

        int catalog = ReaderConnectionStatus.Step.CATALOG.ordinal();
        int catalogProgress = progress(state, catalog);
        String catalogMarker;
        if (catalogProgress == ReaderConnectionStatus.COMPLETE) {
            catalogMarker = "live catalog verified";
        } else if (catalogProgress == ReaderConnectionStatus.FAILED) {
            catalogMarker = "live catalog failed";
        } else if (catalogProgress == ReaderConnectionStatus.WORKING) {
            catalogMarker = "live refresh in progress";
        } else {
            catalogMarker = "not verified yet";
        }
        line(out, "Catalog result: " + catalogMarker);
        line(out, "Saved catalog opened this session: "
                + (state != null && state.cachedCatalog ? "yes" : "no"));

        line(out, "Stages:");
        ReaderConnectionStatus.Step[] steps = ReaderConnectionStatus.Step.values();
        for (int i = 0; i < steps.length; i++) {
            String label = state == null || state.labels == null || i >= state.labels.length
                    ? "Status omitted" : safeStageLabel(steps[i], state.labels[i]);
            long elapsed = state == null || state.elapsed == null || i >= state.elapsed.length
                    ? 0 : Math.max(0, state.elapsed[i]);
            StringBuilder stage = new StringBuilder("  ").append(steps[i].title).append(": ")
                    .append(label).append(" (").append(progressLabel(progress(state, i)));
            if (elapsed > 0) stage.append(String.format(Locale.ROOT, ", %.1f s", elapsed / 1000.0));
            stage.append(')');
            line(out, stage.toString());
        }

        line(out, "Recent connection events (up to 12):");
        String[] events = state == null ? null : state.log;
        int count = events == null ? 0 : Math.min(events.length, MAX_LOG_ENTRIES);
        int first = events == null ? 0 : events.length - count;
        if (count == 0) {
            line(out, "  No connection events recorded.");
        } else {
            for (int i = first; i < events.length; i++) line(out, "  " + safeEvent(events[i]));
        }
        line(out, "Android events (milliseconds since app connection setup):");
        appendTrace(out, androidTrace, 16, 2300, false);
        line(out, "Native events (milliseconds since transport start):");
        appendTrace(out, nativeTrace == null ? null : nativeTrace.split("\n", -1),
                96, Math.min(MAX_NATIVE_LOG_CHARS, MAX_OUTPUT_CHARS - out.length() - 50), true);
        return out.toString();
    }

    private static String familySummary(Family family) {
        return family == null ? "unknown" : family.summary();
    }

    private static void appendTrace(StringBuilder out, String[] events, int maxEvents, int budget,
                                    boolean nativeEvents) {
        if (events == null || events.length == 0 || (events.length == 1 && events[0].isEmpty())) {
            line(out, "  No events recorded.");
            return;
        }
        int first = events.length;
        int used = 0;
        String[] safe = new String[Math.min(maxEvents, events.length)];
        while (first > 0 && events.length - first < safe.length) {
            String value = events[first - 1];
            String sanitized = safeTraceLine(value, nativeEvents);
            String candidate = sanitized == null
                    ? "Event omitted (unrecognized detail)" : sanitized;
            if (used + candidate.length() + 3 > budget) break;
            safe[events.length - first] = candidate;
            used += candidate.length() + 3;
            first--;
        }
        if (first > 0) line(out, "  Earlier events omitted.");
        for (int i = events.length - first - 1; i >= 0; i--) line(out, "  " + safe[i]);
    }

    private static String safeTraceLine(String value, boolean nativeEvents) {
        if (value == null || value.length() > 512) return null;
        java.util.regex.Matcher prefix = TRACE_PREFIX.matcher(value);
        if (!prefix.matches()) return null;
        String detail = prefix.group(2);
        String safeDetail = nativeEvents ? safeNativeTraceDetail(detail) : safeAndroidTraceDetail(detail);
        return safeDetail == null ? null : "+" + prefix.group(1) + "ms " + safeDetail;
    }

    private static String safeNativeTraceDetail(String detail) {
        for (String allowed : SAFE_NATIVE_TRACE_DETAILS) if (allowed.equals(detail)) return allowed;

        java.util.regex.Matcher matched = RENDEZVOUS_EVENT.matcher(detail);
        if (matched.matches()) {
            return "UDP rendezvous · phone IPv6=" + matched.group(1) + " IPv4=" + matched.group(2)
                    + " · hub confirmed=" + matched.group(3);
        }
        matched = SIGNED_ROUTES_EVENT.matcher(detail);
        if (matched.matches()) {
            return "Signed routes · IPv6=" + matched.group(1) + " IPv4=" + matched.group(2);
        }
        matched = DIRECT_ROUTE_EVENT.matcher(detail);
        if (matched.matches()) {
            return "Direct WireGuard · " + matched.group(1) + " UDP · " + matched.group(2)
                    + " lease · Tor off";
        }
        matched = TOR_ERROR_DETAIL.matcher(detail);
        if (matched.matches()) return "Tor " + matched.group(1) + " failed";
        matched = ENROLLMENT_STATUS_EVENT.matcher(detail);
        if (matched.matches()) return "Enrollment status · " + matched.group(1);
        matched = CONNECTION_STAGE_STARTED_EVENT.matcher(detail);
        if (matched.matches()) return detail;
        matched = CONNECTION_STAGE_TIMED_EVENT.matcher(detail);
        if (matched.matches()) {
            long elapsed = decimal(matched.group(2));
            if (elapsed > 86_400_000L) return null;
            return "Connection stage · " + matched.group(1) + " · " + matched.group(2) + " ms";
        }
        matched = HTTP_EVENT.matcher(detail);
        if (matched.matches()) {
            long status = decimal(matched.group(1));
            long bytes = decimal(matched.group(2));
            long elapsed = decimal(matched.group(3));
            if (status < 100 || status > 599 || bytes > 100_000_000L || elapsed > 86_400_000L) {
                return null;
            }
            return "WireGuard HTTP " + status + " · " + bytes + " bytes · " + elapsed + " ms";
        }
        return null;
    }

    private static String safeEnrollmentStatus(String nativeTrace) {
        if (nativeTrace == null || nativeTrace.isEmpty()) return "unknown";
        String status = "unknown";
        String[] events = nativeTrace.split("\\n", -1);
        for (String event : events) {
            if (event.length() > 512) continue;
            java.util.regex.Matcher prefix = TRACE_PREFIX.matcher(event);
            if (!prefix.matches()) continue;
            String detail = prefix.group(2);
            if (!detail.startsWith("Enrollment status · ")) continue;
            java.util.regex.Matcher matched = ENROLLMENT_STATUS_EVENT.matcher(detail);
            status = matched.matches() ? matched.group(1) : "unknown";
        }
        return status;
    }

    private static String safeAndroidTraceDetail(String detail) {
        for (String allowed : SAFE_ANDROID_TRACE_DETAILS) if (allowed.equals(detail)) return allowed;

        String[] observedPrefixes = {
                "Native WireGuard configuration loaded ",
                "Signed Tor address changed ",
                "Android default network changed "
        };
        for (String prefix : observedPrefixes) {
            if (!detail.startsWith(prefix)) continue;
            String network = safeNetworkCompact(detail.substring(prefix.length()));
            return network == null ? prefix.trim() + " · network summary omitted"
                    : prefix.trim() + " · " + network;
        }

        String requestPrefix = "Private request failed · ";
        if (detail.startsWith(requestPrefix)) {
            String status = safeConnectionStatus(ReaderConnectionStatus.Step.CONNECT,
                    detail.substring(requestPrefix.length()));
            return status == null ? null : requestPrefix + status;
        }
        String printPrefix = "Remote print request failed · ";
        if (detail.startsWith(printPrefix)) {
            String status = safeConnectionStatus(ReaderConnectionStatus.Step.CONNECT,
                    detail.substring(printPrefix.length()));
            return status == null ? null : printPrefix + status;
        }
        return null;
    }

    private static String safeNetworkCompact(String value) {
        if (value == null) return null;
        java.util.regex.Matcher matched = SAFE_NETWORK_COMPACT.matcher(value);
        if (!matched.matches()) return null;
        boolean vpn = "VPN".equals(matched.group(1));
        if (vpn != (matched.group(2) != null)) return null;
        return value;
    }

    private static long decimal(String value) {
        try {
            return Long.parseLong(value);
        } catch (NumberFormatException invalid) {
            return Long.MAX_VALUE;
        }
    }

    static String safeNativeStageHint(String hint) {
        if (hint == null) return "";
        switch (hint) {
            case "direct IPv4":
            case "direct IPv6":
            case "offline":
            case "connecting":
            case "connected":
            case "failed":
                return hint;
            default:
                return "";
        }
    }

    private static String safeMode(String mode) {
        if ("paired private WireGuard".equals(mode)
                || "paired not configured".equals(mode)
                || "paired settings unavailable".equals(mode)) return mode;
        return "unknown";
    }

    private static String safeStageLabel(ReaderConnectionStatus.Step step, String label) {
        String safe = safeConnectionStatus(step, label);
        return safe == null ? "Status omitted" : safe;
    }

    private static String safeConnectionStatus(ReaderConnectionStatus.Step step, String label) {
        if (label == null) return null;
        for (String allowed : safeLabels(step)) if (allowed.equals(label)) return allowed;
        if (step == ReaderConnectionStatus.Step.CONNECT) {
            java.util.regex.Matcher matched = TOR_ERROR_DETAIL.matcher(label);
            if (matched.matches()) return "Tor " + matched.group(1) + " failed";
        }
        return null;
    }

    private static String safeEvent(String event) {
        if (event != null && event.length() <= 256) {
            String cacheEvent = "Opened saved catalog";
            if (event.endsWith(cacheEvent)) {
                String elapsed = event.substring(0, event.length() - cacheEvent.length());
                if (safeElapsedPrefix(elapsed)) return elapsed + cacheEvent;
            }
            for (ReaderConnectionStatus.Step step : ReaderConnectionStatus.Step.values()) {
                String marker = step.title + " · ";
                int at = event.lastIndexOf(marker);
                if (at < 0) continue;
                String elapsed = event.substring(0, at);
                if (!safeElapsedPrefix(elapsed)) continue;
                String label = safeConnectionStatus(step, event.substring(at + marker.length()));
                if (label != null) return elapsed + marker + label;
            }
        }
        return "Connection event omitted (unrecognized status)";
    }

    private static boolean safeElapsedPrefix(String value) {
        return value != null && value.matches(" {0,5}[0-9]+\\.[0-9]s  ");
    }

    private static String[] safeLabels(ReaderConnectionStatus.Step step) {
        switch (step) {
            case CONNECT:
                return new String[]{"Waiting", "Starting private connection", "Could not start private connection",
                        "Set a signed Tor address in Settings", "Connecting to private server",
                        "Requesting library data", "Requesting server PDF",
                        "Server unavailable", "Connected",
                        "Tor route refresh · device already enrolled", "Starting Tor · restricted onion registration",
            "Starting Tor · signed authorization",
                        "Cached lease · connecting WireGuard with Tor asleep",
                        "Direct UDP handshake timed out · switching to encrypted Tor WireGuard relay",
                        "Direct UDP unavailable · switching to encrypted Tor WireGuard relay",
                        "Smoke mode · public UDP skipped · opening encrypted Tor WireGuard relay",
                        "Tor stopped · X-Wing lease verified · connecting WireGuard",
                        "Cached WireGuard handshake complete",
                        "Encrypted Tor WireGuard relay handshake complete",
                        "WireGuard handshake complete · sealed lease saved",
                        "Recovering the direct route over Nostr",
                        "Nostr could not restore the direct route",
                        "Connecting to an encrypted DERP relay",
                        "DERP relay unavailable",
                        "Encrypted DERP WireGuard relay handshake complete",
                        "DERP WireGuard relay · cached hub membership · Tor off",
                        "Direct WireGuard · IPv4 UDP · cached lease · Tor off",
                        "Direct WireGuard · IPv4 UDP · new lease · Tor off",
                        "Direct WireGuard · IPv6 UDP · cached lease · Tor off",
                        "Direct WireGuard · IPv6 UDP · new lease · Tor off",
                        "Tor WireGuard relay · same signed hub membership · Tor active",
                        "Restricted Tor discovery key rejected", "Onion discovery key mismatch",
                        "Tor discovery timed out", "X-Wing lease verification failed",
                        "Reader invite expired · change Tor address",
                        "Registration verified · WireGuard handshake timed out",
                        "The Reader hub no longer recognizes this device.",
                        "Tor WireGuard relay unavailable", "Tor WireGuard relay timed out",
                        "Tor WireGuard fallback timed out",
                        "Direct WireGuard unavailable · Tor stayed asleep",
                        "Tor bootstrap failed", "Tor rendezvous failed",
                        "This one-time invite has been used or rejected.",
                        "Reader registration or direct connection failed",
                        "Offline · no active network", "Private connection unavailable",
                        "Private connection setup failed", "Private server is offline or unreachable."};
            case AUTHORIZE:
                return new String[]{"Waiting", "Automatic approval couldn’t be verified",
                        "Waiting for owner approval", "Approved",
                        "This one-time invite has been used or rejected.",
                        "Restricted Tor discovery key rejected"};
            case CATALOG:
                return new String[]{"Waiting", "Checking saved catalog", "Refreshing in background",
                        "Loading verified catalog", "Opened saved catalog", "Verified catalog ready",
                        "Offline · saved catalog available", "Could not load catalog"};
            default:
                return new String[0];
        }
    }

    private static String safeNetworkType(String type) {
        if ("Wi-Fi".equals(type) || "Cellular".equals(type) || "Ethernet".equals(type)
                || "VPN".equals(type) || "Bluetooth".equals(type) || "Other".equals(type)
                || "No active network".equals(type) || "Unavailable".equals(type)) return type;
        return "Unknown";
    }

    private static String safeTransportList(String transports) {
        if (transports == null || transports.isEmpty()) return "unknown";
        StringBuilder safe = new StringBuilder();
        for (String type : transports.split(", ")) {
            if ("Wi-Fi".equals(type) || "Cellular".equals(type) || "Ethernet".equals(type)
                    || "Bluetooth".equals(type)) {
                if (safe.length() > 0) safe.append(", ");
                safe.append(type);
            }
        }
        return safe.length() == 0 ? "unknown" : safe.toString();
    }

    private static int progress(ReaderConnectionStatus.Snapshot state, int index) {
        return state == null || state.progress == null || index >= state.progress.length
                ? ReaderConnectionStatus.WAITING : state.progress[index];
    }

    private static String progressLabel(int progress) {
        if (progress == ReaderConnectionStatus.WAITING) return "waiting";
        if (progress == ReaderConnectionStatus.WORKING) return "working";
        if (progress == ReaderConnectionStatus.FAILED) return "failed";
        if (progress == ReaderConnectionStatus.COMPLETE) return "complete";
        return Math.max(0, Math.min(100, progress)) + "%";
    }

    private static String route(Boolean present) {
        return present == null ? "unknown" : present ? "yes" : "no";
    }

    private static String clean(String value, int maxChars) {
        if (value == null || value.isEmpty()) return "unknown";
        StringBuilder safe = new StringBuilder(Math.min(value.length(), maxChars));
        for (int i = 0; i < value.length() && safe.length() < maxChars; i++) {
            char c = value.charAt(i);
            safe.append(Character.isISOControl(c) ? ' ' : c);
        }
        if (value.length() > maxChars && maxChars > 1) {
            safe.setLength(maxChars - 1);
            safe.append('…');
        }
        return safe.toString();
    }

    private static void line(StringBuilder out, String value) {
        if (out.length() != 0) out.append('\n');
        out.append(value);
    }
}
