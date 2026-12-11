package com.bayfitt.reader.gpu;

import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import android.util.Base64;
import java.io.IOException;
import java.security.KeyPairGenerator;
import java.security.KeyStore;
import java.security.cert.Certificate;
import java.security.spec.ECGenParameterSpec;
import java.util.UUID;
import org.json.JSONArray;

/** Attests the installed package via Android Keystore, including sideloaded releases. */
final class ReaderEnrollment {
    private ReaderEnrollment() {}

    // Called by the native transport after the pinned owner server requests enrollment.
    static String attest(byte[] challenge) throws Exception {
        String alias = "private-reader-enroll-" + UUID.randomUUID();
        KeyStore keys = KeyStore.getInstance("AndroidKeyStore");
        keys.load(null);
        try {
            KeyPairGenerator generator = KeyPairGenerator.getInstance(KeyProperties.KEY_ALGORITHM_EC, "AndroidKeyStore");
            generator.initialize(new KeyGenParameterSpec.Builder(alias, KeyProperties.PURPOSE_SIGN)
                    .setAlgorithmParameterSpec(new ECGenParameterSpec("secp256r1"))
                    .setDigests(KeyProperties.DIGEST_SHA256)
                    .setAttestationChallenge(challenge)
                    .build());
            generator.generateKeyPair();
            Certificate[] chain = keys.getCertificateChain(alias);
            if (chain == null || chain.length < 2 || chain.length > 8) {
                throw new IOException("Android key attestation is unavailable");
            }
            JSONArray encoded = new JSONArray();
            for (Certificate certificate : chain) {
                encoded.put(Base64.encodeToString(certificate.getEncoded(), Base64.NO_WRAP));
            }
            return encoded.toString();
        } finally {
            keys.deleteEntry(alias);
        }
    }
}
