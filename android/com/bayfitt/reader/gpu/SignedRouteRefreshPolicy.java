package com.bayfitt.reader.gpu;

/** Throttles signed relay-profile refreshes without suppressing retries or expiry refreshes. */
final class SignedRouteRefreshPolicy {
    static final long RETRY_DELAY_MILLIS = 30_000L;
    static final long REFRESH_INTERVAL_MILLIS = 60_000L;

    private String hub = "";
    private long nextRefreshAtMillis;

    /** Returns true when a profile fetch should start and reserves its retry window. */
    boolean due(String candidateHub, long nowMillis) {
        if (candidateHub == null || candidateHub.isEmpty()) return false;
        if (!candidateHub.equals(hub)) {
            hub = candidateHub;
            nextRefreshAtMillis = nowMillis;
        }
        if (nowMillis < nextRefreshAtMillis) return false;
        nextRefreshAtMillis = after(nowMillis, RETRY_DELAY_MILLIS);
        return true;
    }

    void failed(String candidateHub, long nowMillis) {
        if (candidateHub == null || candidateHub.isEmpty()) return;
        hub = candidateHub;
        nextRefreshAtMillis = after(nowMillis, RETRY_DELAY_MILLIS);
    }

    void succeeded(String candidateHub, long nowMillis) {
        if (candidateHub == null || candidateHub.isEmpty()) return;
        hub = candidateHub;
        nextRefreshAtMillis = after(nowMillis, REFRESH_INTERVAL_MILLIS);
    }

    private static long after(long nowMillis, long delayMillis) {
        if (nowMillis > Long.MAX_VALUE - delayMillis) return Long.MAX_VALUE;
        return nowMillis + delayMillis;
    }
}
