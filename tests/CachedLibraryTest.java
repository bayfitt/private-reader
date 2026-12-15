package com.bayfitt.reader.gpu;

import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.security.MessageDigest;
import java.util.Locale;
import java.util.concurrent.atomic.AtomicInteger;

import org.json.JSONArray;
import org.json.JSONObject;

public final class CachedLibraryTest {
    private static final ServerOrigin OWNER = ServerOrigin.DEFAULT;
    private static final OwnerFetch.Control CONTROL = ServerOptionsTest.control();

    private static void check(boolean passed, String message) {
        if (!passed) throw new AssertionError(message);
    }

    private static String digest(byte[] input) throws Exception {
        StringBuilder result = new StringBuilder();
        for (byte b : MessageDigest.getInstance("SHA-256").digest(input)) {
            result.append(String.format(Locale.ROOT, "%02x", b & 255));
        }
        return result.toString();
    }

    public static void main(String[] args) throws Exception {
        if (args.length == 1) System.load(args[0]);
        byte[] shard = new JSONObject().put("schema", 1).put("kind", "catalog")
                .put("works", new JSONArray().put(new JSONObject().put("title", "Genesis")
                        .put("categories", new JSONArray().put("Tanakh"))))
                .toString().getBytes(StandardCharsets.UTF_8);
        String sha = digest(shard);
        String id = sha.substring(0, 32);
        byte[] root = new JSONObject().put("schema", 1).put("kind", "root").put("works", 1)
                .put("catalog", new JSONArray().put(new JSONObject().put("id", id).put("sha256", sha)))
                .toString().getBytes(StandardCharsets.UTF_8);
        AtomicInteger requests = new AtomicInteger();

        File directory = Files.createTempDirectory("reader-catalog-test-").toFile();
        TextCache cache = new TextCache(directory, 1);
        try {
            OwnerFetch.setDefaultAccess((ServerOptionsTest.GetOnly)(origin, url, accept, control) -> {
                requests.incrementAndGet();
                try {
                    ServerOptionsTest.Connection fetch = new ServerOptionsTest.Connection(url);
                    fetch.body = url.getFile().equals("/api/catalog.json") ? root : shard;
                    fetch.length = fetch.body.length;
                    return fetch;
                } catch (Exception e) {
                    throw new IOException(e);
                }
            });
            PublicLibrary live = new PublicLibrary(cache);
            check(live.cachedCatalog(OWNER, CONTROL) == null, "Fresh install has no saved catalog");
            check(live.catalog(OWNER, CONTROL).getJSONArray("publicWorks").length() == 1, "Verified first catalog");
            check(requests.get() == 2, "Only root and one shard were fetched");
            OwnerFetch.setDefaultAccess((ServerOptionsTest.GetOnly)(origin, url, accept, control) -> {
                throw new IOException("Test network offline");
            });
            PublicLibrary reopened = new PublicLibrary(new TextCache(directory, 1));
            check(reopened.cachedCatalog(OWNER, CONTROL).getJSONArray("toc").length() == 1,
                    "Reopen verifies and displays the catalog with the network offline");
            check(reopened.cachedCatalog(ServerOrigin.parse("https://replica.invalid:443"), CONTROL) == null,
                    "Another server cannot use the owner's saved root");
            try {
                reopened.catalog(OWNER, CONTROL);
                throw new AssertionError("Refresh unexpectedly succeeded while offline");
            } catch (IOException expected) {
                check(reopened.cachedCatalog(OWNER, CONTROL) != null, "Failed refresh preserves the saved root");
            }
            cache.clear();
            check(reopened.cachedCatalog(OWNER, CONTROL) == null, "Clearing data removes the saved root");
            System.out.println("Verified cold fetch, offline restart, origin separation, failed refresh, and cache clearing");
        } finally {
            OwnerFetch.setDefaultAccess(null);
            cache.clear();
            Files.delete(directory.toPath());
        }
    }
}
