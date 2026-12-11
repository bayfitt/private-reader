package com.bayfitt.reader.gpu;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;

public final class ReaderUpdateResult extends BroadcastReceiver {
    @Override public void onReceive(Context context,Intent result) {
        ReaderUpdates.get(context).installResult(result);
    }
}
