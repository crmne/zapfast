package io.github.abhida.zapfast;

import android.Manifest;
import android.app.Notification;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.content.pm.ServiceInfo;
import android.os.Build;
import android.os.IBinder;
import android.util.Log;

/**
 * Keeps the process running while another app is in front, so messages keep
 * arriving. It does nothing itself: the connection lives in the native half.
 */
public final class MessageService extends Service {
    private static final int NOTIFICATION = 1;
    private static final String CALLING = "calling";

    /** Starts the service, or tells the running one whether a call is on. */
    static void start(Context context, boolean calling) {
        Intent intent = new Intent(context, MessageService.class).putExtra(CALLING, calling);
        try {
            context.startForegroundService(intent);
        } catch (IllegalStateException refused) {
            // Android refuses a start from the background.
            Log.w("ZapFast", "could not keep running in the background", refused);
        }
    }

    static void stop(Context context) {
        context.stopService(new Intent(context, MessageService.class));
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        boolean calling = intent != null && intent.getBooleanExtra(CALLING, false);
        PendingIntent open = PendingIntent.getActivity(
                this,
                0,
                new Intent(this, MainActivity.class).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
                PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
        Notification notification = new Notification.Builder(this, Notifications.SERVICE)
                .setSmallIcon(R.drawable.ic_message)
                .setColor(getColor(R.color.zapfast_green))
                .setContentTitle(getString(R.string.app_name))
                .setContentText(getString(calling ? R.string.service_call : R.string.service_text))
                .setContentIntent(open)
                .setOngoing(true)
                .setShowWhen(false)
                .build();
        // Types are only told apart from Android 14 on.
        int type = Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE
                ? ServiceInfo.FOREGROUND_SERVICE_TYPE_REMOTE_MESSAGING
                : 0;
        // A call goes on with the screen off, which takes a microphone the
        // person has already allowed.
        if (calling && checkSelfPermission(Manifest.permission.RECORD_AUDIO)
                == PackageManager.PERMISSION_GRANTED) {
            type |= ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE;
        }
        try {
            if (type == 0) {
                startForeground(NOTIFICATION, notification);
            } else {
                startForeground(NOTIFICATION, notification, type);
            }
        } catch (RuntimeException refused) {
            Log.w("ZapFast", "could not keep running in the background", refused);
            stopSelf();
        }
        // Without the activity there is nothing to keep running, so a
        // process Android ended is not started again.
        return START_NOT_STICKY;
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
