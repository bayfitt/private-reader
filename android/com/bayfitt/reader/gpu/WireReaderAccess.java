package com.bayfitt.reader.gpu;

import android.content.Context;
import android.net.ConnectivityManager;
import android.net.LinkProperties;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.os.SystemClock;
import android.util.Log;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileNotFoundException;
import java.io.IOException;
import java.io.InputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Collections;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.TimeoutException;

import static com.bayfitt.reader.gpu.ReaderConnectionStatus.Step.CONNECT;
import static com.bayfitt.reader.gpu.ReaderConnectionStatus.WORKING;
import static com.bayfitt.reader.gpu.ReaderConnectionStatus.FAILED;

/** Routes the reader through the private signed-address WireGuard hub. */
final class WireReaderAccess implements OwnerFetch.DefaultAccess {
    private static final String BOOTSTRAP_ASSET = "bootstrap.json";
    private static final int MAX_BOOTSTRAP_BYTES = 8192;
    private static final long SETUP_TIMEOUT_SECONDS = 130;
    private static WireReaderAccess instance;
    private static volatile boolean nativeLoaded;

    private final Context context;
    private final File directory;
    private final ReaderConnectionStatus status = new ReaderConnectionStatus();
    private final AndroidConnectionDiagnostics diagnostics;
    private final ExecutorService background = Executors.newSingleThreadExecutor();
    private final Object nativeLock = new Object();
    private volatile Settings settings = new Settings("");
    private volatile String displayStatus = "Waiting for a signed Tor address";
    private volatile String verifiedSerial = "";
    private volatile String verifiedEnrollmentState = "unknown";
    private volatile boolean requesting;
    private final SignedRouteRefreshPolicy routeRefreshPolicy = new SignedRouteRefreshPolicy();
    private volatile ReaderLocalConnection downloading;
    private volatile OwnerFetch.Control printing;

    long bodyProgress(RequestScope.Ticket ticket) {
        ReaderLocalConnection active = downloading;
        if (!ticket.owns(active)) return 0;
        long snapshot = bodyProgressNative();
        return downloading == active ? snapshot : 0;
    }
    long printProgress(OwnerFetch.Control owner) {
        if (owner == null || printing != owner || owner.canceled()) return 0;
        long snapshot = bodyProgressNative();
        return printing == owner ? snapshot : 0;
    }
    static final String SPENT = "This one-time invite has been used or rejected.";
    static final String UNAUTHORIZED = "Restricted Tor discovery key rejected";
    private volatile IOException setupFailure;
    private Future<?> setup;
    private boolean callbackRegistered;
    private Runnable readyCallback;
    private String observedNetworkState;

    static final class Settings {
        final String hubId;
        final ServerOrigin origin;

        Settings(String hubId) {
            this.hubId = hubId;
            this.origin = ServerOrigin.paired(hubId);
        }
    }

    private WireReaderAccess(Context context) {
        this.context = context.getApplicationContext();
        directory = new File(this.context.getFilesDir(), "wire");
        diagnostics = new AndroidConnectionDiagnostics(this.context);
    }

    static synchronized WireReaderAccess forContext(Context context) {
        if (instance == null) instance = new WireReaderAccess(context);
        return instance;
    }

    ReaderConnectionStatus status() { return status; }
    AndroidConnectionDiagnostics diagnostics() { return diagnostics; }
    Settings settings() { return settings; }
    String statusText() { return cleanStatus(displayStatus); }
    String enrolledSerial() { return verifiedSerial; }
    String enrollmentStatus() { return verifiedEnrollmentState; }
    String nativeDiagnostics() { return nativeLoaded ? diagnosticsNative() : ""; }
    String trafficSummary() { return nativeLoaded ? trafficNative() : "WireGuard module unavailable\n"; }

    // The Rust status lock is independent of the blocking request and contains
    // only fixed, secret-free stage names. Never wait on nativeLock on the UI.
    void pollProgress() {
        if (!requesting) return;
        String current = cleanStatus(statusNative());
        if (!requesting) return;
        if (current.startsWith("Direct WireGuard · ") || current.startsWith("Tor WireGuard relay · ")
                || current.startsWith("DERP WireGuard relay · ")) {
            displayStatus = current;
            // The tunnel is already usable while a large HTTP response is
            // still streaming. Don't label its transfer as another handshake.
            status.update(CONNECT, current, ReaderConnectionStatus.COMPLETE);
            status.update(ReaderConnectionStatus.Step.AUTHORIZE, "Approved", ReaderConnectionStatus.COMPLETE);
        } else if (current.startsWith("Starting Tor") || current.startsWith("Tor route refresh")
                || current.startsWith("Recovering the direct route over Nostr")
                || current.startsWith("Connecting to an encrypted DERP relay")
                || current.startsWith("Cached lease")
                || current.startsWith("Cached UDP")
                || current.startsWith("Direct UDP") || current.startsWith("UDP rendezvous")
                || current.startsWith("Tor stopped") || current.startsWith("Direct read interrupted")) {
            displayStatus = current;
            status.update(CONNECT, current, WORKING);
        }
    }

    String readProgress(RequestScope.Ticket ticket) {
        if (!requesting || !ticket.owns(downloading)) return "Preparing…";
        String stage = displayStatus;
        if (stage.startsWith("Tor WireGuard relay · ")) return "WireGuard via Tor relay";
        if (stage.startsWith("DERP WireGuard relay · ")) return "WireGuard via DERP relay";
        if (stage.startsWith("Direct WireGuard · IPv6")) return "Direct WireGuard · IPv6";
        if (stage.startsWith("Direct WireGuard · IPv4")) return "Direct WireGuard · IPv4";
        if (stage.startsWith("Recovering the direct route over Nostr"))
            return "Recovering the direct route over Nostr…";
        if (stage.startsWith("Connecting to an encrypted DERP relay"))
            return "Connecting to an encrypted DERP relay…";
        if (stage.startsWith("Starting Tor") || stage.startsWith("Tor route refresh"))
            return "Recovering the network route over Tor…";
        if (stage.startsWith("Direct read interrupted"))
            return "Connection interrupted · retrying once…";
        if (stage.startsWith("Cached lease") || stage.startsWith("Cached UDP"))
            return "Opening WireGuard with the saved lease…";
        if (stage.startsWith("UDP rendezvous") || stage.startsWith("Tor stopped"))
            return "Connecting directly over WireGuard…";
        if (stage.startsWith("Direct UDP"))
            return "Direct connection unavailable. Connecting over Tor…";
        return "Opening the private connection…";
    }

    private static native String configureNative(String directory, String bundle,
                                                  boolean explicitChange) throws IOException;
    private static native boolean installRoutesNative(byte[] config);
    private static native byte[] requestNative(String hub, String target, long prefetchId)
            throws IOException;
    private static native void cancelPrefetchNative(long prefetchId);
    private static native byte[] requestNativePost(String hub, byte[] jsonBody) throws IOException;
    private static native String statusNative();
    private static native long bodyProgressNative();
    private static native String diagnosticsNative();
    private static native String enrollmentNative();
    private static native String enrolledSerialNative();
    private static native String trafficNative();
    private static native void networkChangeNative();

    private static synchronized void loadNative() throws IOException {
        if (nativeLoaded) return;
        try {
            System.loadLibrary("reader_wire");
            nativeLoaded = true;
        } catch (UnsatisfiedLinkError error) {
            throw new IOException("Private Reader transport could not be loaded", error);
        }
    }

    /** Starts native bootstrap on a worker so a cold Tor setup never blocks UI. */
    synchronized void initialize() { initialize(null); }

    synchronized void initialize(Runnable onReady) {
        if (onReady != null) readyCallback = onReady;
        if (setup != null) {
            if (setup.isDone()) notifyReady();
            return;
        }
        status.update(CONNECT, "Starting private connection", WORKING);
        try {
            loadNative();
        } catch (IOException error) {
            setupFailure = error;
            displayStatus = "Private connection unavailable";
            status.update(CONNECT, "Could not start private connection", FAILED);
            notifyReady();
            return;
        }
        setup = background.submit(() -> {
            try {
                String bundle = bootstrapBundle();
                String hub;
                synchronized (nativeLock) {
                    hub = validateHubId(configureNative(directory.getAbsolutePath(), bundle, false));
                    settings = new Settings(hub);
                    if (!hub.isEmpty()) installBundledRoutes();
                    refreshNativeStateLocked();
                    refreshEnrollmentStateLocked();
                }
                if (hub.isEmpty()) {
                    displayStatus = "No signed Tor address configured";
                    status.update(CONNECT, "Set a signed Tor address in Settings", FAILED);
                } else {
                    status.update(CONNECT, "Connecting to private server", WORKING);
                    registerNetworkCallback();
                }
                diagnostics.observe("Native WireGuard configuration loaded");
            } catch (IOException error) {
                setupFailure = error;
                synchronized (nativeLock) {
                    refreshEnrollmentStateLocked();
                }
                displayStatus = "Private connection setup failed";
                diagnostics.event("Native WireGuard configuration failed");
                status.update(CONNECT, "Could not start private connection", FAILED);
            } finally {
                notifyReady();
            }
        });
    }

    private synchronized void notifyReady() {
        Runnable callback = readyCallback;
        readyCallback = null;
        if (callback != null) callback.run();
    }

    /** Applies a signed invite or bootstrap JSON without saving it in preferences. */
    Settings changeAddress(String invitation) throws IOException {
        String bundle = invitation == null ? "" : invitation.trim();
        if (!isInviteOrJson(bundle)) {
            throw new IOException("Paste a signed private-reader:4:invite URI or invitation JSON. A bare .onion address is not enough.");
        }
        try {
            awaitSetup();
        } catch (IOException initialSetupFailure) {
            // A tokenless public first run may have no saved profile yet. Allow
            // the explicit invitation operation to recover after a transient
            // setup error, but never race an initialization still in progress.
            if (setupPending()) throw initialSetupFailure;
            loadNative();
        }
        try {
            synchronized (nativeLock) {
                String hub = validateHubId(configureNative(directory.getAbsolutePath(), bundle, true));
                Settings updated = new Settings(hub);
                settings = updated;
                refreshNativeStateLocked();
                refreshEnrollmentStateLocked();
                setupFailure = null;
                if (hub.isEmpty()) {
                    displayStatus = "Address removed; waiting for a signed invite";
                    status.update(CONNECT, "Set a signed Tor address in Settings", FAILED);
                } else {
                    status.update(CONNECT, "Connecting to private server", WORKING);
                    registerNetworkCallback();
                }
                diagnostics.observe("Signed Tor address changed");
                return updated;
            }
        } catch (IOException error) {
            throw new IOException(friendlyEnrollmentFailure(error));
        }
    }

    /** Retry the saved profile without asking an already-enrolled reader for another invite. */
    void retrySavedAccess(Runnable finished) {
        background.execute(() -> {
            try {
                loadNative();
                String bundle = bootstrapBundle();
                synchronized (nativeLock) {
                    String hub = validateHubId(configureNative(directory.getAbsolutePath(), bundle, false));
                    settings = new Settings(hub);
                    refreshNativeStateLocked();
                    refreshEnrollmentStateLocked();
                    setupFailure = null;
                    if (!hub.isEmpty()) registerNetworkCallback();
                }
            } catch (IOException | RuntimeException error) {
                diagnostics.event("Saved Reader connection retry failed");
                displayStatus = "Private connection unavailable";
            } finally {
                if (finished != null) finished.run();
            }
        });
    }

    private String readEnrolledSerialLocked() {
        if (!nativeLoaded) return "";
        try {
            String serial = enrolledSerialNative();
            return ReaderEnrollmentUiState.isVerifiedSerial(serial) ? serial : "";
        } catch (RuntimeException | LinkageError unavailable) {
            return "";
        }
    }

    private void refreshEnrollmentStateLocked() {
        verifiedSerial = readEnrolledSerialLocked();
        verifiedEnrollmentState = readEnrollmentStateLocked();
    }

    private String readEnrollmentStateLocked() {
        if (!nativeLoaded) return "unknown";
        try {
            String value = enrollmentNative();
            if (value == null) return "unknown";
            switch (value) {
                case "enrolled": case "not enrolled": case "pending":
                case "expired": case "rejected": return value;
                default: return "unknown";
            }
        } catch (RuntimeException | LinkageError unavailable) {
            return "unknown";
        }
    }

    private static String friendlyEnrollmentFailure(IOException error) {
        String message = error.getMessage();
        if (message == null) return "Couldn't connect with this invitation. Check your connection and try again.";
        String lower = message.toLowerCase(java.util.Locale.ROOT);
        if (lower.contains("used") || lower.contains("rejected")) {
            return SPENT + " Ask for a fresh invite.";
        }
        if (lower.contains("expired")) {
            return "This invitation has expired. Ask for a new one.";
        }
        if (lower.contains("offline") || lower.contains("network") || lower.contains("timeout")
                || lower.contains("interrupted") || lower.contains("unavailable")
                || lower.contains("connect")) {
            return "Couldn't connect right now. Check your connection and try again. The pasted text stays here; ask for a fresh invitation if this one was already used.";
        }
        if (lower.contains("invalid") || lower.contains("signature") || lower.contains("format")) {
            return "We couldn't verify this invitation. Check that you copied the full signed text.";
        }
        return "Couldn't connect with this invitation. Check your connection and try again.";
    }

    private static boolean isInviteOrJson(String value) {
        if (value.isEmpty() || value.length() > MAX_BOOTSTRAP_BYTES) return false;
        if (value.startsWith("private-reader:4:invite:")) return true;
        return value.startsWith("{") && value.endsWith("}");
    }

    private static String validateHubId(String hub) throws IOException {
        if (hub == null || hub.isEmpty()) return "";
        if (!hub.matches("[0-9a-f]{64}")) {
            throw new IOException("The private hub returned an invalid identity");
        }
        return hub;
    }

    private void installBundledRoutes() {
        try (InputStream input = context.getAssets().open("reader-routes.bin");
             ByteArrayOutputStream bytes = new ByteArrayOutputStream()) {
            byte[] buffer = new byte[512];
            for (int amount; (amount = input.read(buffer)) >= 0;) {
                if (bytes.size() + amount > 2048) {
                    diagnostics.event("Signed relay configuration rejected");
                    return;
                }
                bytes.write(buffer, 0, amount);
            }
            diagnostics.event(installRoutesNative(bytes.toByteArray())
                    ? "Signed relay configuration loaded" : "Signed relay configuration rejected");
        } catch (FileNotFoundException absent) {
            // The generic APK uses the locally provisioned route configuration.
        } catch (IOException invalid) {
            diagnostics.event("Signed relay configuration rejected");
        }
    }

    private String bootstrapBundle() throws IOException {
        try (InputStream input = context.getAssets().open(BOOTSTRAP_ASSET);
             ByteArrayOutputStream bytes = new ByteArrayOutputStream()) {
            byte[] block = new byte[2048];
            for (int count; (count = input.read(block)) != -1; ) {
                if (bytes.size() + count > MAX_BOOTSTRAP_BYTES) {
                    throw new IOException("Bundled address configuration is too large");
                }
                bytes.write(block, 0, count);
            }
            return bytes.toString("UTF-8").trim();
        } catch (FileNotFoundException missing) {
            return "";
        }
    }

    private void awaitSetup() throws IOException {
        initialize();
        Future<?> pending;
        synchronized (this) { pending = setup; }
        if (pending == null) {
            if (setupFailure != null) throw setupFailure;
            return;
        }
        try {
            pending.get(SETUP_TIMEOUT_SECONDS, TimeUnit.SECONDS);
        } catch (InterruptedException interrupted) {
            Thread.currentThread().interrupt();
            throw new IOException("Private connection setup was interrupted", interrupted);
        } catch (TimeoutException timeout) {
            throw new IOException("Private connection setup is still running. Try again shortly.", timeout);
        } catch (ExecutionException failure) {
            throw new IOException("Private connection setup failed. Check the signed invite and network.");
        }
        if (setupFailure != null) {
            throw new IOException("Private connection setup failed. Check the signed invite and network.");
        }
    }

    private static String cleanStatus(String value) {
        if (value == null) return "Connection status unavailable";
        String clean = value.trim();
        if (clean.isEmpty() || clean.length() > 160
                || clean.chars().anyMatch(Character::isISOControl)
                || clean.matches(".*[A-Za-z0-9_+/=-]{32,}.*")
                || clean.contains("private-reader:4:invite:")) {
            return "Connection status available";
        }
        return clean;
    }

    private void refreshNativeStateLocked() {
        displayStatus = cleanStatus(statusNative());
    }

    @Override public HttpURLConnection open(ServerOrigin origin, URL url, String accept,
                                            OwnerFetch.Control control) throws IOException {
        if (control.canceled()) throw new IOException("Request canceled");
        if (!origin.usesPrivateWire()) {
            throw new IOException("Direct server URLs are disabled. Use a signed Tor address invitation.");
        }
        Settings selected = readySettings();
        if (!origin.isDefaultSelection() && !selected.origin.cacheKey().equals(origin.cacheKey())) {
            throw new IOException("The signed Tor address changed");
        }
        ReaderLocalConnection connection = new ReaderLocalConnection(this, selected, url, control.prefetch());
        try {
            OwnerFetch.prepare(connection, "GET", accept, control);
            connection.setConnectTimeout((int) TimeUnit.SECONDS.toMillis(SETUP_TIMEOUT_SECONDS));
            connection.setReadTimeout((int) TimeUnit.SECONDS.toMillis(SETUP_TIMEOUT_SECONDS));
            return connection;
        } catch (IOException | RuntimeException error) {
            connection.disconnect();
            throw error;
        }
    }

    byte[] request(Settings selected, String target, ReaderLocalConnection owner) throws IOException {
        awaitSetup();
        if (selected == null || selected.hubId.isEmpty()) {
            throw new IOException("Set a signed Tor address in Settings first.");
        }
        synchronized (nativeLock) {
            if (owner.canceled()) throw new IOException("Request canceled");
            if (settings != selected) throw new IOException("The signed Tor address changed");
            if (owner.prefetchId > 0L) {
                // Adjacent pages can use a warm UDP tunnel. The native entry
                // point cannot start a new dial or wake Tor for prefetch.
                return requestNative(selected.hubId, target, owner.prefetchId);
            }
            // A cached catalog starts a background refresh. Avoid waking Arti
            // when Android has no default network. LAN and unvalidated Wi-Fi
            // can still be usable, so do not require Internet validation.
            if (disconnected()) {
                displayStatus = "Offline · no active network";
                diagnostics.event("Offline · skipped live Reader request");
                status.update(CONNECT, displayStatus, FAILED);
                throw new IOException(displayStatus);
            }
            if (!status.connected()) status.update(CONNECT, "Requesting library data", WORKING);
            requesting = true;
            try {
                downloading = owner;
                byte[] response = requestNative(selected.hubId, target, 0L);
                if (response == null) throw new IOException("Private server returned no response");
                if (settings != selected) throw new IOException("The signed Tor address changed");
                refreshRoutesAfterConnection(selected);
                refreshNativeStateLocked();
                status.update(CONNECT, cleanStatus(displayStatus), ReaderConnectionStatus.COMPLETE);
                status.update(ReaderConnectionStatus.Step.AUTHORIZE, "Approved", ReaderConnectionStatus.COMPLETE);
                return response;
            } catch (IOException error) {
                refreshNativeStateLocked();
                String reason = cleanStatus(error.getMessage());
                boolean denied = SPENT.equals(reason) || UNAUTHORIZED.equals(reason);
                if (denied) {
                    displayStatus = reason;
                    status.update(ReaderConnectionStatus.Step.AUTHORIZE, reason, FAILED);
                } else if (reason.startsWith("Tor ") || reason.startsWith("Registration verified")
                        || reason.startsWith("Direct WireGuard unavailable")
                        || reason.startsWith("Private read interrupted · ")) {
                    displayStatus = reason;
                } else {
                    displayStatus = "Private server is offline or unreachable.";
                }
                diagnostics.event("Private request failed · " + displayStatus);
                status.update(CONNECT, displayStatus, FAILED);
                throw new IOException(denied ? displayStatus + " Ask for a fresh invite." : displayStatus);
            } finally {
                downloading = null;
                requesting = false;
            }
        }
    }

    /** Fetch a separately signed profile only after a private tunnel is live. */
    private void refreshRoutesAfterConnection(Settings selected) {
        long now = SystemClock.elapsedRealtime();
        if (selected == null || !routeRefreshPolicy.due(selected.hubId, now)) return;
        try {
            byte[] response = requestNative(selected.hubId, "/api/private-reader/routes", 0L);
            byte[] signed = ReaderLocalConnection.extractSignedRouteProfile(response);
            if (signed == null) {
                routeRefreshPolicy.failed(selected.hubId, SystemClock.elapsedRealtime());
                diagnostics.event("Signed relay configuration unavailable");
            } else if (!installRoutesNative(signed)) {
                routeRefreshPolicy.failed(selected.hubId, SystemClock.elapsedRealtime());
                diagnostics.event("Signed relay configuration rejected");
            } else {
                routeRefreshPolicy.succeeded(selected.hubId, SystemClock.elapsedRealtime());
                diagnostics.event("Signed relay configuration refreshed");
            }
        } catch (IOException | RuntimeException failure) {
            routeRefreshPolicy.failed(selected.hubId, SystemClock.elapsedRealtime());
            diagnostics.event("Signed relay configuration unavailable");
        }
    }

    void cancelPrefetch(long prefetchId) {
        if (nativeLoaded) cancelPrefetchNative(prefetchId);
    }

    @Override public byte[] postPrint(ServerOrigin origin, byte[] json, OwnerFetch.Control control)
            throws IOException {
        if (control.canceled()) throw new IOException("Request canceled");
        if (origin == null || !origin.usesPrivateWire()) {
            throw new IOException("Use a signed private Reader connection.");
        }
        if (json == null || json.length == 0 || json.length > 20 * 1024) {
            throw new IOException("Remote print request exceeds 20 KiB");
        }
        Settings selected = readySettings();
        if (!origin.isDefaultSelection() && !selected.origin.cacheKey().equals(origin.cacheKey())) {
            throw new IOException("The signed Tor address changed");
        }
        synchronized (nativeLock) {
            if (control.canceled()) throw new IOException("Request canceled");
            if (settings != selected) throw new IOException("The signed Tor address changed");
            if (disconnected()) {
                displayStatus = "Offline · no active network";
                diagnostics.event("Offline · skipped remote print request");
                status.update(CONNECT, displayStatus, FAILED);
                throw new IOException(displayStatus);
            }
            if (!status.connected()) status.update(CONNECT, "Requesting server PDF", WORKING);
            requesting = true;
            try {
                printing = control;
                byte[] response = requestNativePost(selected.hubId, json);
                if (response == null) throw new IOException("Private server returned no print response");
                if (settings != selected) throw new IOException("The signed Tor address changed");
                refreshRoutesAfterConnection(selected);
                refreshNativeStateLocked();
                status.update(CONNECT, cleanStatus(displayStatus), ReaderConnectionStatus.COMPLETE);
                status.update(ReaderConnectionStatus.Step.AUTHORIZE, "Approved", ReaderConnectionStatus.COMPLETE);
                return response;
            } catch (IOException error) {
                refreshNativeStateLocked();
                String reason = cleanStatus(error.getMessage());
                boolean denied = SPENT.equals(reason) || UNAUTHORIZED.equals(reason);
                if (denied) {
                    displayStatus = reason;
                    status.update(ReaderConnectionStatus.Step.AUTHORIZE, reason, FAILED);
                } else if (reason.startsWith("Tor ") || reason.startsWith("Registration verified")
                        || reason.startsWith("Direct WireGuard unavailable")) {
                    displayStatus = reason;
                } else {
                    displayStatus = "Private server is offline or unreachable.";
                }
                diagnostics.event("Remote print request failed · " + displayStatus);
                status.update(CONNECT, displayStatus, FAILED);
                throw new IOException(denied ? displayStatus + " Ask for a fresh invite." : displayStatus);
            } finally {
                printing = null;
                requesting = false;
            }
        }
    }

    private Settings readySettings() throws IOException {
        awaitSetup();
        Settings selected = settings;
        if (selected.hubId.isEmpty()) throw new IOException("Set a signed Tor address in Settings first.");
        return selected;
    }

    synchronized void networkChanged() {
        String current = currentDefaultNetworkState();
        if (current == null) return;
        if (observedNetworkState == null) {
            observedNetworkState = current;
            return;
        }
        if (observedNetworkState.equals(current)) return;
        observedNetworkState = current;
        diagnostics.observe("Android default network changed");
        // JNI only advances an atomic epoch. Queuing behind a long HTTP
        // call could invalidate the tunnel just recovered by that call.
        if (nativeLoaded) networkChangeNative();
    }

    synchronized boolean setupPending() {
        return setup == null ? setupFailure == null : !setup.isDone();
    }

    private synchronized void registerNetworkCallback() {
        ConnectivityManager connectivity = context.getSystemService(ConnectivityManager.class);
        if (connectivity == null) return;
        if (callbackRegistered) return;
        try {
            connectivity.registerDefaultNetworkCallback(new ConnectivityManager.NetworkCallback() {
                @Override public void onAvailable(Network network) { networkChanged(); }
                @Override public void onLost(Network network) { networkChanged(); }
                @Override public void onCapabilitiesChanged(Network network, NetworkCapabilities caps) {
                    networkChanged();
                }
                @Override public void onLinkPropertiesChanged(Network network, LinkProperties properties) {
                    networkChanged();
                }
                @Override public void onBlockedStatusChanged(Network network, boolean blocked) {
                    diagnostics.event("Android default network blocked for Reader="
                            + (blocked ? "yes" : "no"));
                }
            });
            callbackRegistered = true;
        } catch (RuntimeException error) {
            Log.w("PrivateReader", "Android network notifications unavailable");
            diagnostics.event("Android default network notifications unavailable");
        }
    }

    private boolean disconnected() {
        try {
            ConnectivityManager connectivity = context.getSystemService(ConnectivityManager.class);
            return connectivity != null && connectivity.getActiveNetwork() == null;
        } catch (RuntimeException unavailable) {
            // Missing diagnostics alone must never block a request.
            return false;
        }
    }

    private String currentDefaultNetworkState() {
        ConnectivityManager connectivity = context.getSystemService(ConnectivityManager.class);
        if (connectivity == null) return null;
        try {
            Network network = connectivity.getActiveNetwork();
            if (network == null) return "disconnected";
            LinkProperties properties = connectivity.getLinkProperties(network);
            if (properties == null || properties.getInterfaceName() == null) return null;
            ArrayList<String> addresses = new ArrayList<>();
            for (android.net.LinkAddress address : properties.getLinkAddresses()) {
                addresses.add(address.toString());
            }
            Collections.sort(addresses);
            ArrayList<String> routes = new ArrayList<>();
            for (android.net.RouteInfo route : properties.getRoutes()) routes.add(route.toString());
            Collections.sort(routes);
            return network.getNetworkHandle() + "|" + properties.getInterfaceName()
                    + "|" + addresses + "|" + routes;
        } catch (RuntimeException error) {
            return null;
        }
    }
}
