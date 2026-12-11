package com.bayfitt.reader.gpu;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.ActivityNotFoundException;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Intent;
import android.net.Uri;
import android.provider.MediaStore;
import android.text.InputFilter;
import android.text.InputType;
import android.view.View;
import android.widget.Button;
import android.widget.EditText;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.RadioButton;
import android.widget.RadioGroup;
import android.widget.TextView;
import com.google.zxing.ReaderException;
import com.google.zxing.WriterException;
import java.io.File;
import java.io.IOException;
import java.util.concurrent.ExecutorService;
import java.util.function.Consumer;

@SuppressWarnings("deprecation") // System camera and document picker return to MainActivity.
final class ReaderPairing extends LinearLayout {
    private static final int CAMERA = 601;
    private static final int IMAGE = 602;
    private final Activity activity;
    private final IrohReaderAccess access;
    private final ExecutorService worker;
    private final Runnable selected;
    private final RequestScope connectionTest = new RequestScope();
    private final EditText serverCode, endpoint;
    private final RadioButton manual;
    private final Button apply, copyDevice, showDevice;
    private final TextView status;
    private String deviceCode;

    ReaderPairing(Activity activity, IrohReaderAccess access, ExecutorService worker, Runnable selected,
                  Consumer<View> style) {
        super(activity);
        this.activity = activity;
        this.access = access;
        this.worker = worker;
        this.selected = selected;
        setOrientation(VERTICAL);
        setVisibility(GONE);
        label("Enter or scan the pairing code provided by your server owner.");
        copyDevice = button("Copy device code", () -> {
            activity.getSystemService(ClipboardManager.class).setPrimaryClip(ClipData.newPlainText("Private Reader device code", deviceCode));
            status("Device code copied.");
        });
        showDevice = button("Show device QR", this::showDeviceQr);
        copyDevice.setEnabled(false);
        showDevice.setEnabled(false);
        row(copyDevice, showDevice);
        serverCode = field("Server pairing code", false);
        row(button("Paste code", this::pasteCode), button("Camera", this::takePhoto));
        addView(button("Open QR image", this::chooseImage));

        RadioGroup modes = new RadioGroup(activity);
        RadioButton automatic = radio("Automatic discovery (Nostr)");
        manual = radio("Manual endpoint");
        modes.addView(automatic);
        modes.addView(manual);
        addView(modes);
        endpoint = field("IP:port or HTTPS Iroh relay URL", true);
        endpoint.setVisibility(GONE);
        modes.setOnCheckedChangeListener((group, id) -> endpoint.setVisibility(id == manual.getId() ? VISIBLE : GONE));
        modes.check(automatic.getId());
        apply = button("Use and test connection", this::connect);
        apply.setEnabled(false);
        addView(apply);
        status = label("");
        status.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        NostrRelaySettings relays = new NostrRelaySettings(activity, access, worker,
                () -> access.relayStatus(serverCode.getText().toString().trim()), style);
        addView(relays);

        worker.execute(() -> {
            try {
                String code = access.deviceCode();
                post(() -> {
                    deviceCode = code;
                    copyDevice.setEnabled(true);
                    showDevice.setEnabled(true);
                });
                IrohReaderAccess.Settings settings = access.settings();
                String configuredRelays = access.relays();
                post(() -> {
                    if (serverCode.getText().length() == 0) serverCode.setText(settings.code);
                    if (endpoint.getText().length() == 0) endpoint.setText(settings.lastEndpoint);
                    if (!settings.endpoint.isEmpty()) modes.check(manual.getId());
                    relays.populate(configuredRelays);
                    apply.setEnabled(true);
                });
            } catch (IOException error) {
                post(() -> { status(error.getMessage()); apply.setEnabled(true); });
            }
        });
    }

    void close() { connectionTest.cancel(); }

    private Button button(String text, Runnable click) {
        Button button = new Button(activity);
        button.setText(text);
        button.setAllCaps(false);
        button.setOnClickListener(view -> click.run());
        return button;
    }

    private TextView label(String text) {
        TextView label = new TextView(activity);
        label.setText(text);
        label.setTextSize(15);
        addView(label);
        return label;
    }

    private void row(Button left, Button right) {
        LinearLayout row = new LinearLayout(activity);
        row.addView(left, new LayoutParams(0, -2, 1));
        row.addView(right, new LayoutParams(0, -2, 1));
        addView(row);
    }

    private RadioButton radio(String text) {
        RadioButton button = new RadioButton(activity);
        button.setId(View.generateViewId());
        button.setText(text);
        return button;
    }

    private EditText field(String hint, boolean singleLine) {
        EditText field = new EditText(activity);
        field.setHint(hint);
        field.setTextSize(14);
        field.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
                | (singleLine ? InputType.TYPE_TEXT_VARIATION_URI : InputType.TYPE_TEXT_FLAG_MULTI_LINE));
        if (singleLine) field.setSingleLine(true);
        else field.setMaxLines(4);
        field.setFilters(new InputFilter[]{new InputFilter.LengthFilter(256)});
        addView(field);
        return field;
    }

    private void status(String text) { status.setText(text); }

    private void pasteCode() {
        ClipData clip = activity.getSystemService(ClipboardManager.class).getPrimaryClip();
        CharSequence text = clip == null || clip.getItemCount() == 0 ? null : clip.getItemAt(0).getText();
        if (text == null) status("Copy a server pairing code first.");
        else importCode(text.toString());
    }

    private void importCode(String code) {
        try {
            serverCode.setText(IrohReaderAccess.validateServerCode(code));
            serverCode.setError(null);
            status("Server code ready to use.");
        } catch (IOException error) {
            status(error.getMessage());
        }
    }

    private void connect() {
        final String code = serverCode.getText().toString();
        final boolean useManual = manual.isChecked();
        final String address = useManual ? endpoint.getText().toString().trim() : "";
        if (useManual && address.isEmpty()) {
            endpoint.setError("Enter the server endpoint.");
            return;
        }
        apply.setEnabled(false);
        status("Checking the private reader catalog…");
        worker.execute(() -> {
            RequestScope.Ticket ticket = null;
            try {
                IrohReaderAccess.Settings config = access.configure(code, address);
                post(() -> serverCode.setText(config.code));
                ticket = connectionTest.begin(config.origin);
                PublicLibrary.root(config.origin, ticket);
                String mode = useManual ? "manual endpoint" : access.relayStatus(config.code).startsWith("saved\n")
                        ? "saved endpoint" : "automatic discovery";
                post(() -> {
                    status("Connected via " + mode + ".");
                    selected.run();
                });
            } catch (OwnerFetch.ApprovalRequired error) {
                post(() -> status("Ask the server owner to approve this device."));
            } catch (Exception error) {
                post(() -> status(error.getMessage()));
            } finally {
                if (ticket != null) ticket.finished();
                post(() -> apply.setEnabled(true));
            }
        });
    }

    private void showDeviceQr() {
        try {
            ImageView image = new ImageView(activity);
            image.setImageBitmap(PairingQr.render(deviceCode));
            image.setAdjustViewBounds(true);
            image.setMaxHeight(Math.round(320 * getResources().getDisplayMetrics().density));
            image.setContentDescription("Device public pairing QR code");
            new AlertDialog.Builder(activity).setTitle("Device pairing QR").setView(image)
                    .setPositiveButton("Done", null).show();
        } catch (WriterException error) {
            status("The device QR could not be drawn. Use Copy device code.");
        }
    }

    private void chooseImage() {
        launch(new Intent(Intent.ACTION_OPEN_DOCUMENT).setType("image/*").addCategory(Intent.CATEGORY_OPENABLE), IMAGE);
    }

    private void takePhoto() {
        File photo = PairingPhotoProvider.photo(activity);
        if (photo.exists() && !photo.delete()) {
            status("The camera temporary file is unavailable.");
            return;
        }
        Uri uri = PairingPhotoProvider.uri(activity);
        Intent intent = new Intent(MediaStore.ACTION_IMAGE_CAPTURE).putExtra(MediaStore.EXTRA_OUTPUT, uri)
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_GRANT_WRITE_URI_PERMISSION);
        intent.setClipData(ClipData.newRawUri("Pairing QR photo", uri));
        launch(intent, CAMERA);
    }

    private void launch(Intent intent, int request) {
        try {
            activity.startActivityForResult(intent, request);
        } catch (ActivityNotFoundException error) {
            status("That image source is unavailable. You can paste a pairing code.");
        }
    }

    void activityResult(int request, int result, Intent data) {
        if (request == CAMERA) {
            Uri uri = PairingPhotoProvider.uri(activity);
            activity.revokeUriPermission(uri, Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_GRANT_WRITE_URI_PERMISSION);
            if (result == Activity.RESULT_OK) readQr(uri, PairingPhotoProvider.photo(activity));
            else PairingPhotoProvider.photo(activity).delete();
        } else if (request == IMAGE && result == Activity.RESULT_OK && data != null && data.getData() != null
                && "content".equals(data.getData().getScheme())) {
            readQr(data.getData(), null);
        }
    }

    private void readQr(Uri uri, File capture) {
        status("Reading QR code…");
        worker.execute(() -> {
            try {
                String code = PairingQr.read(activity.getContentResolver(), uri);
                post(() -> importCode(code));
            } catch (IOException | ReaderException | SecurityException error) {
                post(() -> status("Couldn’t read a QR code in that image."));
            } finally {
                if (capture != null) capture.delete();
            }
        });
    }
}
