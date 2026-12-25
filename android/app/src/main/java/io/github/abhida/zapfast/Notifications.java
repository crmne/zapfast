package io.github.abhida.zapfast;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.Context;
import android.content.Intent;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;

import java.util.ArrayDeque;
import java.util.Deque;
import java.util.HashMap;
import java.util.Map;

/** Message and call notifications, one per chat. */
final class Notifications {
    static final String SERVICE = "service";
    private static final String MESSAGES = "messages";
    private static final String QUIET = "quiet";
    private static final String CALLS = "calls";
    private static final int MESSAGE = 2;
    private static final int CALL = 3;
    /** Lines kept of a chat's unread messages. */
    private static final int LINES = 6;

    private final Context context;
    private final NotificationManager manager;
    private final Map<String, Deque<String>> lines = new HashMap<>();

    Notifications(Context context) {
        this.context = context;
        manager = context.getSystemService(NotificationManager.class);
        channel(MESSAGES, R.string.channel_messages, NotificationManager.IMPORTANCE_HIGH);
        channel(CALLS, R.string.channel_calls, NotificationManager.IMPORTANCE_HIGH);
        channel(QUIET, R.string.channel_quiet, NotificationManager.IMPORTANCE_LOW);
        channel(SERVICE, R.string.channel_service, NotificationManager.IMPORTANCE_MIN);
    }

    private void channel(String id, int name, int importance) {
        NotificationChannel channel =
                new NotificationChannel(id, context.getString(name), importance);
        channel.setShowBadge(!id.equals(SERVICE));
        manager.createNotificationChannel(channel);
    }

    private static String tag(String account, String chat) {
        return account + "/" + chat;
    }

    synchronized boolean show(String title, String body, String picture, boolean silent,
            String account, String chat, String message) {
        if (!manager.areNotificationsEnabled()) {
            return false;
        }
        boolean call = message == null;
        String tag = tag(account, chat);
        Intent open = new Intent(context, MainActivity.class)
                // Intents that differ in their extras alone count as one.
                .setAction("open " + tag + (call ? " call" : ""))
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                .putExtra(MainActivity.ACCOUNT, account)
                .putExtra(MainActivity.CHAT, chat)
                .putExtra(MainActivity.MESSAGE, message);
        Notification.Builder builder =
                new Notification.Builder(context, call ? CALLS : silent ? QUIET : MESSAGES)
                        .setSmallIcon(R.drawable.ic_message)
                        .setColor(context.getColor(R.color.zapfast_green))
                        .setContentTitle(title)
                        .setContentText(body)
                        .setAutoCancel(true)
                        .setShowWhen(true)
                        .setCategory(call ? Notification.CATEGORY_CALL : Notification.CATEGORY_MESSAGE)
                        .setContentIntent(PendingIntent.getActivity(
                                context,
                                0,
                                open,
                                PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT));
        if (call) {
            builder.setTimeoutAfter(60_000);
        } else {
            Deque<String> unread = lines.computeIfAbsent(tag, key -> new ArrayDeque<>());
            unread.addLast(body);
            while (unread.size() > LINES) {
                unread.removeFirst();
            }
            if (unread.size() == 1) {
                builder.setStyle(new Notification.BigTextStyle().bigText(body));
            } else {
                Notification.InboxStyle style = new Notification.InboxStyle();
                unread.forEach(style::addLine);
                builder.setStyle(style);
            }
        }
        if (picture != null) {
            Bitmap bitmap = BitmapFactory.decodeFile(picture);
            if (bitmap != null) {
                builder.setLargeIcon(bitmap);
            }
        }
        manager.notify(tag, call ? CALL : MESSAGE, builder.build());
        return true;
    }

    synchronized void withdraw(String account, String chat, boolean call) {
        String tag = tag(account, chat);
        if (!call) {
            lines.remove(tag);
        }
        manager.cancel(tag, call ? CALL : MESSAGE);
    }

    /** The chat was opened from its notification, which Android removed. */
    synchronized void opened(String account, String chat) {
        lines.remove(tag(account, chat));
    }
}
