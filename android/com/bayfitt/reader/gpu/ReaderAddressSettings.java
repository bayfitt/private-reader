package com.bayfitt.reader.gpu;

import android.app.Activity;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.text.InputFilter;
import android.text.InputType;
import android.view.View;
import android.view.inputmethod.EditorInfo;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.TextView;
import java.io.IOException;
import java.util.concurrent.ExecutorService;

/** Paste-only signed invitation form shared by first-run enrollment and Access settings. */
final class ReaderAddressSettings extends LinearLayout {
    private static final int MAX_INVITE_CHARS = 8192;
    private final Activity activity;
    private final WireReaderAccess access;
    private final ExecutorService worker;
    private final Runnable connected;
    private final boolean firstRun;
    private final EditText invitation;
    private final Button connect;
    private final Button paste;
    private final TextView serial;
    private final TextView status;
    private final Button copyFailure;
    private final ProgressBar progress;
    private long operation;
    private boolean pending;

    ReaderAddressSettings(Activity activity, WireReaderAccess access, ExecutorService worker,
                          boolean firstRun, Runnable connected) {
        super(activity);
        this.activity = activity;
        this.access = access;
        this.worker = worker;
        this.firstRun = firstRun;
        this.connected = connected;
        setOrientation(VERTICAL);
        setVisibility(firstRun ? VISIBLE : GONE);

        TextView heading = label(firstRun ? "Connect to Private Reader" : "Invitation");
        heading.setTextSize(20);
        label(firstRun
                ? "Paste the signed invitation you received, then connect. It is used only to enroll this installation."
                : "Use a signed invitation to connect or update Reader access.");
        invitation = new EditText(activity);
        invitation.setHint("Paste the full signed Reader invitation");
        invitation.setTextSize(14);
        invitation.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_MULTI_LINE
                | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        invitation.setImeOptions(EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING);
        invitation.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO_EXCLUDE_DESCENDANTS);
        invitation.setMinLines(3);
        invitation.setMaxLines(7);
        invitation.setFilters(new InputFilter[]{new InputFilter.LengthFilter(MAX_INVITE_CHARS)});
        invitation.setContentDescription("Signed Reader invitation text");
        addView(invitation, new LayoutParams(-1, -2));

        paste = ClipboardActionButton.paste(activity,"Paste invitation",this::paste);
        addView(paste);
        connect = button(firstRun ? "Connect" : "Connect with invitation", this::connect);
        connect.setContentDescription(firstRun
                ? "Connect using the signed Reader invitation"
                : "Connect using a signed Reader invitation");
        addView(connect);

        serial = label("Enrolled serial: Checking…");
        serial.setTextSize(11);
        serial.setAlpha(0.7f);
        serial.setVisibility(firstRun ? GONE : VISIBLE);
        refreshEnrollment();

        status = label("");
        status.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        status.setTextIsSelectable(true);
        copyFailure=ClipboardActionButton.copy(activity,"Copy error",this::copyFailure);
        copyFailure.setVisibility(GONE);
        addView(copyFailure,new LayoutParams(-1,-2));
        progress = new ProgressBar(activity, null, android.R.attr.progressBarStyleHorizontal);
        progress.setVisibility(GONE);
        progress.setContentDescription("Reader enrollment in progress");
        addView(progress, new LayoutParams(-1,
                Math.max(1, Math.round(4 * activity.getResources().getDisplayMetrics().density))));
    }

    private TextView label(String text) {
        TextView label = new TextView(activity);
        label.setText(text);
        label.setTextSize(14);
        addView(label);
        return label;
    }

    private Button button(String text, Runnable action) {
        Button button = new Button(activity);
        button.setText(text);
        button.setAllCaps(false);
        button.setOnClickListener(view -> action.run());
        return button;
    }

    void refreshEnrollment() {
        if (serial == null) return;
        String verified = access.enrolledSerial();
        serial.setText(ReaderEnrollmentUiState.isVerifiedSerial(verified)
                ? "Enrolled serial: " + verified : "Enrollment not confirmed yet");
    }

    private void paste() {
        ClipboardManager clipboard = activity.getSystemService(ClipboardManager.class);
        ClipData clip = clipboard == null ? null : clipboard.getPrimaryClip();
        if (clip == null || clip.getItemCount() == 0) {
            showFailure("Copy the signed invitation first, then tap Paste invitation.");
            return;
        }
        try {
            CharSequence text = clip.getItemAt(0).coerceToText(activity);
            if (text == null || text.length() == 0) {
                showFailure("The clipboard has no invitation text. Copy the full invitation and try again.");
            } else {
                invitation.setText(text);
                invitation.setError(null);
                status.setText("");
                copyFailure.setVisibility(GONE);
            }
        } catch (RuntimeException unavailable) {
            showFailure("The invitation could not be pasted. Copy it again and retry.");
        }
    }

    private void connect() {
        if (pending) return;
        String text = invitation.getText().toString().trim();
        if (!isInviteOrJson(text)) {
            invitation.setError("Paste the full signed Reader invitation.");
            showFailure("A signed private-reader:4:invite: invitation or its signed JSON is required.");
            return;
        }

        final long request = ++operation;
        setPending(true);
        status.setText("Checking the invitation and connecting securely… This can take up to two minutes.");
        copyFailure.setVisibility(GONE);
        worker.execute(() -> {
            try {
                access.changeAddress(text);
                String verified = access.enrolledSerial();
                if (!ReaderEnrollmentUiState.isVerifiedSerial(verified)) {
                    throw new IOException("Enrollment has not been confirmed yet. Keep this invitation and try again.");
                }
                postIfCurrent(request, () -> {
                    invitation.setText("");
                    invitation.setError(null);
                    status.setText("Reader connected. Your invitation has been used for this installation.");
                    copyFailure.setVisibility(GONE);
                    refreshEnrollment();
                    connected.run();
                });
            } catch (IOException error) {
                String message = safeMessage(error.getMessage());
                postIfCurrent(request, () -> showFailure(message));
            } catch (RuntimeException error) {
                postIfCurrent(request, () -> showFailure(
                        "Couldn't connect right now. Check your connection and try again."));
            } catch (LinkageError error) {
                postIfCurrent(request, () -> showFailure(
                        "Private connection support is unavailable. Try again after updating the app."));
            } finally {
                postIfCurrent(request, () -> setPending(false));
            }
        });
    }

    private static String safeMessage(String message) {
        if (message == null || message.isEmpty() || message.length() > 180
                || message.chars().anyMatch(Character::isISOControl)
                || message.contains("private-reader:4:invite:")) {
            return "Couldn't connect. Check your connection and invitation, then try again.";
        }
        return message;
    }

    private static boolean isInviteOrJson(String text) {
        return !text.isEmpty() && text.length() <= MAX_INVITE_CHARS
                && (text.startsWith("private-reader:4:invite:")
                || text.startsWith("{") && text.endsWith("}"));
    }

    private void showFailure(String message) {
        status.setText(message);
        copyFailure.setVisibility(VISIBLE);
    }

    private void copyFailure() {
        try {
            ClipboardManager clipboard=activity.getSystemService(ClipboardManager.class);
            if(clipboard==null)throw new IllegalStateException("Clipboard unavailable");
            clipboard.setPrimaryClip(ClipData.newPlainText("Private Reader error",status.getText()));
            android.widget.Toast.makeText(activity,"Error copied.",android.widget.Toast.LENGTH_SHORT).show();
        } catch(RuntimeException unavailable) {
            android.widget.Toast.makeText(activity,"Error could not be copied.",android.widget.Toast.LENGTH_SHORT).show();
        }
    }

    private void setPending(boolean value) {
        pending = value;
        progress.setIndeterminate(value);
        progress.setVisibility(value ? VISIBLE : GONE);
        connect.setEnabled(!value);
        invitation.setEnabled(!value);
        paste.setEnabled(!value);
    }

    private void postIfCurrent(long request, Runnable action) {
        activity.runOnUiThread(() -> {
            if (request != operation || activity.isFinishing() || activity.isDestroyed()) return;
            action.run();
        });
    }
}
