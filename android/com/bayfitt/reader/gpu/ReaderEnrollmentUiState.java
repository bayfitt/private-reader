package com.bayfitt.reader.gpu;

/** Small, native-independent rules for showing first-run invitation UI. */
final class ReaderEnrollmentUiState {
    private ReaderEnrollmentUiState() {}

    static boolean isVerifiedSerial(String serial) {
        if (serial == null || serial.length() != 24) return false;
        for (int i = 0; i < serial.length(); i++) {
            char value = serial.charAt(i);
            if (!((value >= '0' && value <= '9') || (value >= 'A' && value <= 'F'))) return false;
        }
        return true;
    }

    static boolean needsInvitation(String serial, String hubId, String enrollmentStatus) {
        if (isVerifiedSerial(serial)) return false;
        return hubId == null || hubId.isEmpty() || "pending".equals(enrollmentStatus);
    }
}
