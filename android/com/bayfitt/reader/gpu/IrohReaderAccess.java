package com.bayfitt.reader.gpu;

import android.content.Context;
import android.content.SharedPreferences;
import android.net.ConnectivityManager;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.util.Log;
import java.io.File;
import java.io.IOException;
import java.net.HttpURLConnection;
import java.net.URL;

import static com.bayfitt.reader.gpu.ReaderConnectionStatus.*;
import static com.bayfitt.reader.gpu.ReaderConnectionStatus.Step.*;

/** Routes the main reader's requests through an Iroh session with a pinned peer. */
final class IrohReaderAccess implements OwnerFetch.DefaultAccess {
    private static IrohReaderAccess instance;
    private final Context context;
    private final File directory;
    private final SharedPreferences preferences;
    private final ReaderConnectionStatus status = new ReaderConnectionStatus();
    private volatile Settings settings;
    private volatile Settings started;
    private File socket;
    private int socketNumber;
    private boolean callbackRegistered;
    private String relays;

    static final class Settings {
        final String code, endpoint, lastEndpoint;
        final ServerOrigin origin;

        Settings(String code, String endpoint, String lastEndpoint) {
            this.code = code;
            this.endpoint = endpoint;
            this.lastEndpoint = lastEndpoint;
            this.origin = ServerOrigin.paired(code);
        }
    }

    private IrohReaderAccess(Context context) {
        this.context = context.getApplicationContext();
        directory = new File(this.context.getFilesDir(), "iroh");
        preferences = this.context.getSharedPreferences("reader_iroh_pairing", Context.MODE_PRIVATE);
    }

    static synchronized IrohReaderAccess forContext(Context context) {
        if (instance == null) instance = new IrohReaderAccess(context);
        return instance;
    }

    ReaderConnectionStatus status() { return status; }

    private static native String startNative(String directory, String code, String endpoint, String socket, String relays, boolean enroll) throws IOException;
    private static native String deviceCodeNative(String directory) throws IOException;
    private static native String validateNative(String code, String endpoint) throws IOException;
    private static native String normalizeRelaysNative(String relays, boolean updateActive) throws IOException;
    private static native String relayStatusNative() throws IOException;
    private static native void networkChangeNative();

    private static void loadNative() throws IOException {
        try {
            System.loadLibrary("reader_iroh");
        } catch (UnsatisfiedLinkError error) {
            throw new IOException("Private Reader transport could not be loaded", error);
        }
    }

    String deviceCode() throws IOException {
        loadNative();
        return deviceCodeNative(directory.getAbsolutePath());
    }

    static String validateServerCode(String code) throws IOException {
        loadNative();
        return validateNative(code, "");
    }

    Settings settings() throws IOException {
        Settings saved = settings;
        return saved == null ? loadSettings() : saved;
    }

    private synchronized Settings loadSettings() throws IOException {
        if (settings != null) return settings;
        loadNative();
        String storedRelays = preferences.getString("nostr_relays", null);
        try {
            relays = normalizeRelaysNative(storedRelays, false);
        } catch (IOException invalidRelays) {
            relays = normalizeRelaysNative(null, false);
        }
        String lastEndpoint = preferences.getString("endpoint", "");
        String endpoint = preferences.getBoolean("manual", false) ? lastEndpoint : "";
        String code = preferences.getString("code", "");
        settings = new Settings(code.isEmpty() ? "" : validateNative(code, endpoint), endpoint, lastEndpoint);
        return settings;
    }

    synchronized String relays() throws IOException {
        settings();
        return relays;
    }

    synchronized String configureRelays(String requested) throws IOException {
        settings();
        String updated = normalizeRelaysNative(requested, true);
        SharedPreferences.Editor save = preferences.edit();
        if (requested == null || updated.equals(normalizeRelaysNative(null, false))) {
            save.remove("nostr_relays");
        } else {
            save.putString("nostr_relays", updated);
        }
        save.apply();
        relays = updated;
        return updated;
    }

    String relayStatus(String code) {
        Settings active = started;
        if (active == null || active != settings || !active.code.equals(code)) return "";
        try {
            return relayStatusNative();
        } catch (IOException error) {
            return "";
        }
    }

    synchronized Settings configure(String code, String endpoint) throws IOException {
        Settings previous = settings();
        String pin = validateNative(code, endpoint);
        if (previous.code.equals(pin) && previous.endpoint.equals(endpoint)) return previous;
        String lastEndpoint = endpoint.isEmpty() ? previous.lastEndpoint : endpoint;
        Settings next = new Settings(pin, endpoint, lastEndpoint);
        preferences.edit().putString("code", pin).putBoolean("manual", !endpoint.isEmpty())
                .putString("endpoint", lastEndpoint).apply();
        settings = next;
        return next;
    }

    void networkChanged() {
        if (settings != null) networkChangeNative();
    }

    private synchronized File start(Settings selected) throws IOException {
        if (settings != selected) throw new IOException("The reader connection changed");
        if (selected.code.isEmpty()) throw new IOException("Pair with a server first.");
        if (started == selected) return socket;
        status.update(CONNECT, "Starting private connection", WORKING);
        try {
            File next = new File(directory, "r" + (++socketNumber) + ".sock");
            startNative(directory.getAbsolutePath(), selected.code, selected.endpoint, next.getName(), relays, false);
            started = selected;
            socket = next;
            if (!callbackRegistered) registerNetworkCallback();
            return socket;
        } catch (IOException error) {
            status.update(CONNECT, "Could not start private connection", FAILED);
            throw error;
        }
    }

    ReaderLocalConnection update(Settings selected, String path) throws IOException {
        URL url = new URL(OwnerFetch.ORIGIN + "/__reader_updates/" + path);
        ReaderLocalConnection connection = new ReaderLocalConnection(url, start(selected));
        connection.setReadTimeout(35_000);
        return connection;
    }

    private void registerNetworkCallback() {
        ConnectivityManager connectivity = context.getSystemService(ConnectivityManager.class);
        if (connectivity == null) return;
        try {
            connectivity.registerDefaultNetworkCallback(new ConnectivityManager.NetworkCallback() {
                @Override public void onAvailable(Network network) { networkChanged(); }
                @Override public void onLost(Network network) { networkChanged(); }
                @Override public void onCapabilitiesChanged(Network network, NetworkCapabilities caps) { networkChanged(); }
            });
            callbackRegistered = true;
        } catch (RuntimeException error) {
            // MainActivity also notifies Iroh on resume.
            Log.w("PrivateReader", "Android network notifications unavailable", error);
        }
    }

    @Override public HttpURLConnection open(ServerOrigin origin, URL url, String accept, OwnerFetch.Control control) throws IOException {
        if (control.canceled()) throw new IOException("Request canceled");
        Settings selected = settings();
        if (!selected.origin.cacheKey().equals(origin.cacheKey())) throw new IOException("The paired server changed");
        ReaderLocalConnection connection = new ReaderLocalConnection(url, start(selected)) {
            @Override public int getResponseCode() throws IOException {
                final int code;
                try {
                    code = super.getResponseCode();
                } catch (IOException failure) {
                    if (!control.canceled() && settings == selected) status.update(CONNECT, "Server unavailable", FAILED);
                    throw failure;
                }
                if (settings != selected) throw new IOException("The reader connection changed");
                if (code == 503) {
                    String stage = getHeaderField("X-Reader-Connection");
                    String message;
                    if ("discovery".equals(stage)) {
                        message = "Couldn’t find the server through Nostr. See Nostr relays in Settings.";
                    } else if ("approval-denied".equals(stage)) {
                        status.update(AUTHORIZE, "Automatic approval couldn’t be verified", FAILED);
                        throw new OwnerFetch.ApprovalRequired(deviceCode());
                    } else if ("approval-unavailable".equals(stage)) {
                        message = "Automatic approval is temporarily unavailable. Try again.";
                    } else if ("dial".equals(stage) && !selected.endpoint.isEmpty()) {
                        message = "Couldn’t reach the manual endpoint. Check the IP:port or Iroh relay URL.";
                    } else if ("request".equals(stage) || "dial".equals(stage)) {
                        message = "The Iroh connection to the server failed. Try again.";
                    } else {
                        message = "The server is busy or unavailable. Try again shortly.";
                    }
                    if (!control.canceled()) status.update(CONNECT, message, FAILED);
                    throw new IOException(message);
                }
                status.update(CONNECT, "Connected", COMPLETE);
                if (code == 403) {
                    status.update(AUTHORIZE, "Waiting for owner approval", FAILED);
                    throw new OwnerFetch.ApprovalRequired(deviceCode());
                }
                status.update(AUTHORIZE, "Approved", COMPLETE);
                return code;
            }
        };
        try {
            OwnerFetch.prepare(connection, "GET", accept, control);
            connection.setReadTimeout(105_000);
            return connection;
        } catch (IOException | RuntimeException error) {
            connection.disconnect();
            throw error;
        }
    }
}
