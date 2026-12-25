package com.bayfitt.reader.gpu;

import java.io.File;
import java.io.IOException;
import java.nio.file.Files;
import java.util.Arrays;
import java.util.concurrent.atomic.AtomicInteger;

public final class ReaderNavigationTest {
    private static void check(boolean condition, String message) {
        if (!condition) throw new AssertionError(message);
    }

    public static void main(String[] args) throws Exception {
        TripleTap taps = new TripleTap(50);
        check(!taps.tap(100,20,20), "single tap");
        check(!taps.tap(240,21,21), "double tap");
        check(taps.tap(380,25,26), "third tap");
        check(!taps.tap(500,20,20), "starts another sequence");
        check(!taps.tap(1000,20,20), "slow taps reset");
        check(!taps.tap(1110,500,20), "distant taps reset");
        check(!taps.tap(1200,500,20) && taps.tap(1290,501,20), "new location works");
        check(AdjacentPolicy.sections(400,800)==1, "ordinary near-edge prefetch");
        check(AdjacentPolicy.sections(2400,800)==2, "medium flick prefetch");
        check(AdjacentPolicy.sections(6000,800)==4, "fast flick loads farther");
        check(!AdjacentPolicy.near(3000,800,1) && AdjacentPolicy.near(3000,800,4), "earlier fast prefetch");
        check(Arrays.equals(AdjacentPolicy.neighbors(3,6),new int[]{4,2}), "warm next and previous");
        check(Arrays.equals(AdjacentPolicy.neighbors(1,6),new int[]{2}), "first chapter has no previous");
        check(Arrays.equals(AdjacentPolicy.neighbors(6,6),new int[]{5}), "last chapter has no next");
        check(AdjacentPolicy.neighbors(1,1).length==0, "single chapter has no neighbors");

        File directory=Files.createTempDirectory("reader-cache-test").toFile();
        TextCache cache=new TextCache(directory,1);
        AtomicInteger requests=new AtomicInteger();
        TextCache.Fetch first=()->{requests.incrementAndGet();return new byte[700_000];};
        TextCache.Verify verify=data->{if(data.length!=700_000)throw new IOException("wrong verified body");};
        cache.get("origin-a/reference-1",first,verify);
        new TextCache(directory,1).get("origin-a/reference-1",first,verify);
        check(requests.get()==1,"verified downloads survive restart");
        Thread.sleep(3);
        cache.get("origin-b/reference-1",first,verify);
        check(requests.get()==2 && cache.size()==700_000,"origin isolation and bounded storage");
        cache.get("origin-a/reference-1",first,verify);
        check(requests.get()==3,"oldest entry was evicted");
        cache.clear();
        check(cache.size()==0,"clear removes downloaded texts");
        cache.setLimit(0);
        cache.get("disabled",first,verify);
        check(cache.size()==0,"zero cap disables storage");
        directory.delete();
        System.out.println("Triple tap, speed-based prefetch, verified cache restart, eviction, clear and zero limit passed");
    }
}
