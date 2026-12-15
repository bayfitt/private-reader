package com.bayfitt.reader.gpu;

import java.net.HttpURLConnection;
import java.net.URL;

public final class ProgressUnitsTest {
    private static void check(boolean value) {
        if (!value) throw new AssertionError();
    }

    public static void main(String[] args) throws Exception {
        check(ProgressUnits.percent(1, 4) == 25);
        check(ProgressUnits.percent(4, 3) == 100);
        check(ProgressUnits.percent(-1, 3) == 0);
        check(ProgressUnits.percent(1, 0) == 0);
        check(ProgressUnits.percent(Long.MAX_VALUE - 1, Long.MAX_VALUE) == 99);
        check(ProgressUnits.percent(9999, 10000) == 99);
        check(ProgressUnits.bytes(177).equals("177 B"));
        check(ProgressUnits.bytes(12500).equals("12.5 kB"));
        check(ProgressUnits.bytes(5_250_000).equals("5.25 MB"));
        check(ProgressUnits.bytes(4_446_101_141L).equals("4.45 GB"));
        RequestScope.Progress large=new RequestScope.Progress("text parts",1,3,581639,1209707,0);
        check(large.percent(0,379033)==48);
        check(large.percent(141961,379033)==59);
        check(large.percent(379033,379033)==79);
        check(new RequestScope.Progress("text parts",2,3,960672,1209707,379033).percent(249035,249035)==100);
        check(new RequestScope.Progress("text parts",1,3,200).percent(1,5)==33);
        check(ProgressUnits.elapsed(999_999_999L).isEmpty());
        check(ProgressUnits.elapsed(35_870_000_000L).equals(" · 35 s"));
        check(ProgressUnits.transfer(24_000,48_000).equals("24.0 kB / 48.0 kB"));
        check(ProgressUnits.transfer(23_999,24_000).equals("23999 / 24000 B"));
        check(ProgressUnits.count("text parts",0,1,0).equals("text parts 0 / 1 · 0 B"));
        check(ProgressUnits.count("sources checked",1,2,8000).equals("sources checked 1 / 2 · 8.0 kB"));
        RequestScope scope = new RequestScope();
        RequestScope.Ticket first = scope.begin(ServerOrigin.DEFAULT);
        HttpURLConnection old = new HttpURLConnection(new URL("https://fixture.invalid")) {
            public void connect() {}
            public void disconnect() {}
            public boolean usingProxy() {return false;}
        };
        first.opened(old);
        check(first.owns(old));
        first.measured("parts",1,3,420);
        RequestScope.Ticket next = scope.begin(ServerOrigin.DEFAULT);
        first.measured("parts",3,3,4096);
        check(first.canceled() && !first.owns(old) && !next.owns(old));
        check(first.progress.done == 1 && next.progress.bytes == 0);
        next.measured("parts",1,2,312);
        check(next.progress.done == 1 && next.progress.total == 2 && next.progress.bytes == 312);
        System.out.println("Progress counters and request isolation passed");
    }
}
