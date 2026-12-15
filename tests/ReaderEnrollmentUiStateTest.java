package com.bayfitt.reader.gpu;

/** Host-side checks for first-run gating and the native verified serial format. */
public final class ReaderEnrollmentUiStateTest {
    private static int assertions;

    private static void check(boolean condition, String message) {
        assertions++;
        if (!condition) throw new AssertionError(message);
    }

    public static void main(String[] args) {
        String serial = "0123456789ABCDEF01234567";
        check(ReaderEnrollmentUiState.isVerifiedSerial(serial), "native serial format accepted");
        check(!ReaderEnrollmentUiState.isVerifiedSerial("0123456789abcdef01234567"),
                "lowercase serial rejected");
        check(!ReaderEnrollmentUiState.isVerifiedSerial("0123456789ABCDEF0123456"),
                "short serial rejected");
        check(ReaderEnrollmentUiState.needsInvitation("", "", "unknown"),
                "tokenless public first run requests invitation");
        check(ReaderEnrollmentUiState.needsInvitation("", "hub", "pending"),
                "pending native registration requests invitation");
        check(!ReaderEnrollmentUiState.needsInvitation("", "hub", "enrolled"),
                "configured enrolled profile does not prompt without a serial yet");
        check(!ReaderEnrollmentUiState.needsInvitation(serial, "", "unknown"),
                "verified cached profile suppresses first-run prompt");
        check(!ReaderEnrollmentUiState.needsInvitation(serial, "hub", "pending"),
                "verified profile stays enrolled through transient pending state");
        check(!ReaderEnrollmentUiState.needsInvitation(serial, "hub", "unknown"),
                "verified profile stays enrolled through offline or unknown status");
        System.out.println("Reader enrollment UI assertions passed: " + assertions);
    }
}
