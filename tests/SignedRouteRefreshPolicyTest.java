package com.bayfitt.reader.gpu;

public final class SignedRouteRefreshPolicyTest {
    private static int assertions;

    private static void check(boolean condition, String message) {
        assertions++;
        if (!condition) throw new AssertionError(message);
    }

    public static void main(String[] args) {
        SignedRouteRefreshPolicy policy = new SignedRouteRefreshPolicy();
        check(!policy.due("", 100), "empty hub is not refreshable");
        check(policy.due("hub-a", 100), "new hub fetches immediately");

        policy.failed("hub-a", 100);
        check(!policy.due("hub-a", 100 + SignedRouteRefreshPolicy.RETRY_DELAY_MILLIS - 1),
                "failed request is briefly throttled");
        check(policy.due("hub-a", 100 + SignedRouteRefreshPolicy.RETRY_DELAY_MILLIS),
                "failed request retries after the backoff");

        long installedAt = 50_000;
        policy.succeeded("hub-a", installedAt);
        check(!policy.due("hub-a", installedAt + SignedRouteRefreshPolicy.REFRESH_INTERVAL_MILLIS - 1),
                "installed profile is kept before its refresh interval");
        check(policy.due("hub-a", installedAt + SignedRouteRefreshPolicy.REFRESH_INTERVAL_MILLIS),
                "installed profile is refreshed again after its interval");

        policy.failed("hub-a", 80_000);
        check(policy.due("hub-b", 80_000), "new hub bypasses the previous hub backoff");

        policy.failed("hub-b", Long.MAX_VALUE - 10);
        check(!policy.due("hub-b", Long.MAX_VALUE - 1), "retry deadline saturates safely");
        System.out.println("Signed route refresh assertions passed: " + assertions);
    }
}
