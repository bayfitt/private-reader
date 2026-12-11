package com.bayfitt.reader.gpu;

import android.content.Context;
import android.text.InputFilter;
import android.text.InputType;
import android.view.View;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.TextView;
import java.io.IOException;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.Map;
import java.util.concurrent.ExecutorService;
import java.util.function.Consumer;
import java.util.function.Supplier;

/** Edits the relay list and observes the discovery attempt made by the reader itself. */
final class NostrRelaySettings extends LinearLayout {
    private final IrohReaderAccess access;
    private final ExecutorService worker;
    private final Supplier<String> snapshot;
    private final Consumer<View> style;
    private final LinearLayout details, rows;
    private final Button toggle, add, reset;
    private final EditText address;
    private final TextView activity;
    private final Map<String, TextView> statuses = new LinkedHashMap<>();
    private final Runnable refresh = this::refresh;
    private boolean editing;

    NostrRelaySettings(Context context, IrohReaderAccess access, ExecutorService worker,
                       Supplier<String> snapshot, Consumer<View> style) {
        super(context);
        this.access = access;
        this.worker = worker;
        this.snapshot = snapshot;
        this.style = style;
        setOrientation(VERTICAL);
        toggle = button("Nostr relays", () -> open(detailsVisible() ? GONE : VISIBLE));
        addView(toggle);
        details = column();
        details.setVisibility(GONE);
        addView(details);
        TextView help = label("Automatic discovery requires a relay shared with the server.");
        details.addView(help);
        activity = label("");
        details.addView(activity);
        rows = column();
        details.addView(rows);
        address = new EditText(context);
        address.setHint("wss://relay.example");
        address.setContentDescription("Nostr relay URL");
        address.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_URI
                | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        address.setSingleLine(true);
        address.setFilters(new InputFilter[]{new InputFilter.LengthFilter(256)});
        details.addView(address);
        LinearLayout actions = new LinearLayout(context);
        add = button("Add relay", this::addRelay);
        reset = button("Restore defaults", () -> save(null));
        add.setEnabled(false);
        reset.setEnabled(false);
        actions.addView(add, new LayoutParams(0, -2, 1));
        actions.addView(reset, new LayoutParams(0, -2, 1));
        details.addView(actions);
    }

    private LinearLayout column() {
        LinearLayout layout = new LinearLayout(getContext());
        layout.setOrientation(VERTICAL);
        return layout;
    }

    private TextView label(String text) {
        TextView label = new TextView(getContext());
        label.setText(text);
        label.setTextSize(14);
        return label;
    }

    private Button button(String caption, Runnable click) {
        Button button = new Button(getContext());
        button.setText(caption);
        button.setAllCaps(false);
        button.setOnClickListener(view -> click.run());
        return button;
    }

    private boolean detailsVisible() { return details.getVisibility() == VISIBLE; }

    private void open(int visibility) {
        details.setVisibility(visibility);
        toggle.setText(visibility == VISIBLE ? "Hide Nostr relays" : "Nostr relays");
        track(isShown());
    }

    void populate(String configured) {
        statuses.clear();
        rows.removeAllViews();
        String[] relays = configured.split("\n");
        for (String relay : relays) {
            LinearLayout line = new LinearLayout(getContext());
            LinearLayout description = column();
            description.addView(label(relay));
            TextView state = label("Idle");
            description.addView(state);
            line.addView(description, new LayoutParams(0, -2, 1));
            Button remove = button("Remove", () -> removeRelay(relay));
            remove.setContentDescription("Remove " + relay);
            remove.setEnabled(relays.length > 1);
            line.addView(remove);
            rows.addView(line);
            statuses.put(relay, state);
        }
        add.setEnabled(true);
        reset.setEnabled(true);
        style.accept(details);
        track(isShown());
    }

    private void addRelay() {
        String value = address.getText().toString().trim();
        if (value.isEmpty()) {
            address.setError("Enter a Nostr relay URL.");
            return;
        }
        ArrayList<String> relays = new ArrayList<>(statuses.keySet());
        relays.add(value);
        save(String.join("\n", relays));
    }

    private void removeRelay(String relay) {
        ArrayList<String> relays = new ArrayList<>(statuses.keySet());
        relays.remove(relay);
        save(String.join("\n", relays));
    }

    private void save(String requested) {
        if (editing) return;
        editing = true;
        add.setEnabled(false);
        reset.setEnabled(false);
        address.setError(null);
        worker.execute(() -> {
            try {
                String normalized = access.configureRelays(requested);
                post(() -> {
                    editing = false;
                    address.setText("");
                    populate(normalized);
                });
            } catch (IOException error) {
                post(() -> {
                    editing = false;
                    add.setEnabled(true);
                    reset.setEnabled(true);
                    address.setError(error.getMessage());
                });
            }
        });
    }

    private void track(boolean visible) {
        removeCallbacks(refresh);
        if (visible && detailsVisible()) post(refresh);
    }

    @Override public void onVisibilityAggregated(boolean visible) {
        super.onVisibilityAggregated(visible);
        track(visible);
    }

    @Override protected void onDetachedFromWindow() {
        removeCallbacks(refresh);
        super.onDetachedFromWindow();
    }

    private void refresh() {
        if (!detailsVisible() || !isShown()) return;
        String[] lines = snapshot.get().split("\n");
        String route = lines[0];
        String caption;
        switch (route) {
            case "manual": caption = "Manual endpoint · Nostr idle"; break;
            case "saved": caption = "Using saved endpoint · Nostr idle"; break;
            case "discovering": caption = "Finding the server…"; break;
            case "discovered": caption = "Discovery finished"; break;
            case "failed": caption = "Discovery failed"; break;
            default: caption = "Discovery idle"; break;
        }
        setIfChanged(activity, caption);
        Map<String, String> labels = new LinkedHashMap<>();
        for (int i = 1; i < lines.length; i++) {
            String[] pair = lines[i].split("\t", 2);
            if (pair.length == 2) labels.put(pair[0], pair[1]);
        }
        for (Map.Entry<String, TextView> row : statuses.entrySet()) {
            setIfChanged(row.getValue(), labels.getOrDefault(row.getKey(), "Idle"));
        }
        postDelayed(refresh, 400);
    }

    private static void setIfChanged(TextView view, String value) {
        if (!value.contentEquals(view.getText())) view.setText(value);
    }
}
