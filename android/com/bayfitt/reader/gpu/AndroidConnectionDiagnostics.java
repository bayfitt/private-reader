package com.bayfitt.reader.gpu;

import android.content.Context;
import android.net.ConnectivityManager;
import android.net.LinkAddress;
import android.net.LinkProperties;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.net.RouteInfo;
import android.os.Build;
import android.os.SystemClock;

import java.net.Inet4Address;
import java.net.Inet6Address;
import java.net.InetAddress;
import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.List;

/** Stores route summaries at relevant Android events without retaining network identifiers. */
final class AndroidConnectionDiagnostics {
    private final Context context;
    private final long start = SystemClock.elapsedRealtime();
    private final ArrayDeque<String> events = new ArrayDeque<>();

    AndroidConnectionDiagnostics(Context context) {
        this.context = context;
    }

    synchronized void event(String label) {
        if (events.size() == 16) events.removeFirst();
        events.addLast("+" + (SystemClock.elapsedRealtime() - start) + "ms " + label);
    }

    void observe(String event) {
        event(event + " " + activeNetwork().compact());
    }

    synchronized String[] history() {
        return events.toArray(new String[0]);
    }

    ConnectionDiagnosticsFormatter.Network activeNetwork() {
        try {
            ConnectivityManager manager = context.getSystemService(ConnectivityManager.class);
            if (manager == null) return unavailable("Unavailable");
            Network active = manager.getActiveNetwork();
            if (active == null) return unavailable("No active network");

            NetworkCapabilities caps = manager.getNetworkCapabilities(active);
            List<String> transports = new ArrayList<>();
            boolean vpn = caps != null && caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN);
            if (caps != null) {
                if (caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI)) transports.add("Wi-Fi");
                if (caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR)) transports.add("Cellular");
                if (caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET)) transports.add("Ethernet");
                if (caps.hasTransport(NetworkCapabilities.TRANSPORT_BLUETOOTH)) transports.add("Bluetooth");
            }
            String type = vpn ? "VPN" : caps == null ? "Unknown"
                    : transports.isEmpty() ? "Other" : transports.get(0);
            LinkProperties link = manager.getLinkProperties(active);
            return new ConnectionDiagnosticsFormatter.Network(type, String.join(", ", transports),
                    link == null ? null : family(link, false), link == null ? null : family(link, true),
                    capability(caps, NetworkCapabilities.NET_CAPABILITY_INTERNET),
                    capability(caps, NetworkCapabilities.NET_CAPABILITY_VALIDATED),
                    capability(caps, NetworkCapabilities.NET_CAPABILITY_CAPTIVE_PORTAL),
                    link == null || Build.VERSION.SDK_INT < 30 ? null : link.getNat64Prefix() != null);
        } catch (RuntimeException error) {
            return unavailable("Unavailable");
        }
    }

    private static ConnectionDiagnosticsFormatter.Family family(LinkProperties link, boolean ipv6) {
        int addresses = 0, linkLocal = 0, otherRoutes = 0, specialRoutes = 0;
        boolean defaultRoute = false;
        for (LinkAddress value : link.getLinkAddresses()) {
            InetAddress address = value.getAddress();
            if (!sameFamily(address, ipv6)) continue;
            addresses++;
            if (address.isLinkLocalAddress()) linkLocal++;
        }
        for (RouteInfo route : link.getRoutes()) {
            if (!sameFamily(route.getDestination().getAddress(), ipv6)) continue;
            if (Build.VERSION.SDK_INT >= 33 && route.getType() != RouteInfo.RTN_UNICAST) specialRoutes++;
            else if (route.isDefaultRoute()) defaultRoute = true;
            else otherRoutes++;
        }
        return new ConnectionDiagnosticsFormatter.Family(defaultRoute, addresses, linkLocal,
                otherRoutes, Build.VERSION.SDK_INT >= 33 ? specialRoutes : null);
    }

    private static boolean sameFamily(InetAddress address, boolean ipv6) {
        return ipv6 ? address instanceof Inet6Address : address instanceof Inet4Address;
    }

    private static Boolean capability(NetworkCapabilities caps, int flag) {
        return caps == null ? null : caps.hasCapability(flag);
    }

    private static ConnectionDiagnosticsFormatter.Network unavailable(String type) {
        return new ConnectionDiagnosticsFormatter.Network(type, "", null, null, null, null, null, null);
    }
}
