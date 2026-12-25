package io.github.abhida.zapfast;

import android.Manifest;
import android.annotation.SuppressLint;
import android.app.NativeActivity;
import android.content.ActivityNotFoundException;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.PackageManager;
import android.content.res.Configuration;
import android.database.Cursor;
import android.graphics.Insets;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Environment;
import android.os.PowerManager;
import android.os.Process;
import android.provider.OpenableColumns;
import android.provider.Settings;
import android.system.ErrnoException;
import android.system.Os;
import android.text.format.DateFormat;
import android.util.Log;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.webkit.MimeTypeMap;

import androidx.core.content.FileProvider;

import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.io.OutputStreamWriter;
import java.io.Writer;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;

/**
 * The activity whose window the native half draws in, and the Android
 * services it calls; see src/android.rs. The methods called from there may
 * run on any thread.
 */
public final class MainActivity extends NativeActivity {
    static final String ACCOUNT = "account";
    static final String CHAT = "chat";
    static final String MESSAGE = "message";

    private static final String TAG = "ZapFast";
    private static final int ASK_NOTIFICATIONS = 1;
    private static final int ASK_MICROPHONE = 2;
    private static final long DAY = 24L * 60 * 60 * 1000;

    private TextInput input;
    private Notifications notifications;
    private boolean resident;
    private boolean calling;

    static {
        System.loadLibrary("zapfast");
    }

    private static native void nativeEdit(long sequence, int before, int delete, String insert, int after);

    private static native void nativeKey(long sequence, int code);

    private static native void nativeInsets(int left, int top, int right, int bottom);

    private static native void nativeDark(boolean dark);

    private static native void nativeOpen(String account, String chat, String message);

    private static native void nativePicked(int request, String[] paths);

    private static native void nativeQuit();

    @Override
    protected void onCreate(Bundle state) {
        // The native half starts in `super.onCreate` and reads all of this.
        prepareEnvironment();
        notifications = new Notifications(getApplicationContext());
        reportDark(getResources().getConfiguration());
        reportOpened(getIntent());
        super.onCreate(state);

        getWindow().setDecorFitsSystemWindows(false);
        getWindow().setNavigationBarContrastEnforced(false);
        input = new TextInput(this);
        addContentView(input, new ViewGroup.LayoutParams(1, 1));
        View decor = getWindow().getDecorView();
        decor.setOnApplyWindowInsetsListener((view, insets) -> {
            Insets covered = insets.getInsets(WindowInsets.Type.systemBars()
                    | WindowInsets.Type.displayCutout()
                    | WindowInsets.Type.ime());
            nativeInsets(covered.left, covered.top, covered.right, covered.bottom);
            return insets;
        });
        decor.requestApplyInsets();

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU
                && checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS)
                        != PackageManager.PERMISSION_GRANTED) {
            requestPermissions(
                    new String[] {Manifest.permission.POST_NOTIFICATIONS}, ASK_NOTIFICATIONS);
        }
        // Copies of what was picked or pasted; anything sent has its own.
        new Thread(() -> {
            clean(new File(getCacheDir(), "picked"));
            clean(new File(getCacheDir(), "clipboard"));
            clean(new File(getCacheDir(), "shared"));
        }).start();
    }

    /** Points what the native half knows from Unix at the app's own folders. */
    private void prepareEnvironment() {
        File files = getFilesDir();
        File cache = getCacheDir();
        set("HOME", files.getPath());
        set("XDG_CONFIG_HOME", new File(files, "config").getPath());
        set("XDG_DATA_HOME", new File(files, "data").getPath());
        set("XDG_STATE_HOME", new File(files, "state").getPath());
        set("XDG_CACHE_HOME", cache.getPath());
        set("XDG_RUNTIME_DIR", new File(cache, "run").getPath());
        set("TMPDIR", cache.getPath());
        Locale locale = Locale.getDefault();
        set("LANG", locale.getLanguage() + "_" + locale.getCountry() + ".UTF-8");
        if (!DateFormat.is24HourFormat(this)) {
            set("ZAPFAST_TWELVE_HOUR", "1");
        }
        // Where the fonts for scripts Inter lacks are looked for.
        File fonts = new File(cache, "fonts.conf");
        try (Writer writer = new OutputStreamWriter(
                new FileOutputStream(fonts), StandardCharsets.UTF_8)) {
            writer.write("<?xml version=\"1.0\"?>\n<fontconfig><dir>/system/fonts</dir>"
                    + "<dir>/product/fonts</dir></fontconfig>\n");
            set("FONTCONFIG_FILE", fonts.getPath());
        } catch (IOException error) {
            Log.w(TAG, "could not name the font folders", error);
        }
    }

    private static void set(String name, String value) {
        try {
            Os.setenv(name, value, true);
        } catch (ErrnoException error) {
            Log.w(TAG, "could not set " + name, error);
        }
    }

    private static void clean(File folder) {
        File[] children = folder.listFiles();
        if (children == null) {
            return;
        }
        long old = System.currentTimeMillis() - DAY;
        for (File child : children) {
            if (child.lastModified() < old) {
                File[] inside = child.listFiles();
                if (inside != null) {
                    for (File file : inside) {
                        file.delete();
                    }
                }
                child.delete();
            }
        }
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        reportOpened(intent);
    }

    private void reportOpened(Intent intent) {
        if (intent == null) {
            return;
        }
        String account = intent.getStringExtra(ACCOUNT);
        String chat = intent.getStringExtra(CHAT);
        // Taken once: the intent stays with the activity.
        intent.removeExtra(CHAT);
        if (account != null && chat != null) {
            notifications.opened(account, chat);
            nativeOpen(account, chat, intent.getStringExtra(MESSAGE));
        }
    }

    @Override
    public void onConfigurationChanged(Configuration configuration) {
        super.onConfigurationChanged(configuration);
        reportDark(configuration);
    }

    private static void reportDark(Configuration configuration) {
        nativeDark((configuration.uiMode & Configuration.UI_MODE_NIGHT_MASK)
                == Configuration.UI_MODE_NIGHT_YES);
    }

    @Override
    protected void onDestroy() {
        nativeQuit();
        MessageService.stop(this);
        // The native half cannot start twice in one process, and its threads
        // must not outlive the activity they call.
        Process.killProcess(Process.myPid());
        super.onDestroy();
    }

    // Called by TextInput.

    void edit(long sequence, int before, int delete, String insert, int after) {
        nativeEdit(sequence, before, delete, insert, after);
    }

    void key(long sequence, int code) {
        nativeKey(sequence, code);
    }

    // Called by the native half.

    public void quit() {
        runOnUiThread(this::finishAndRemoveTask);
    }

    public void leave() {
        runOnUiThread(() -> moveTaskToBack(true));
    }

    public void showKeyboard() {
        runOnUiThread(() -> input.show());
    }

    public void hideKeyboard() {
        runOnUiThread(() -> input.hide());
    }

    public void syncText(long applied, String text, int from, int to, boolean secret, boolean moved) {
        runOnUiThread(() -> input.sync(applied, text, from, to, secret, moved));
    }

    /** Draws the system bars' icons to be seen on a dark or a light window. */
    public void suitBars(boolean dark) {
        runOnUiThread(() -> {
            WindowInsetsController controller = getWindow().getInsetsController();
            if (controller != null) {
                int light = WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS
                        | WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS;
                controller.setSystemBarsAppearance(dark ? 0 : light, light);
            }
        });
    }

    public void keepRunning(boolean on) {
        runOnUiThread(() -> {
            resident = on;
            updateService();
            if (on) {
                askUnrestricted();
            }
        });
    }

    public void setCalling(boolean on) {
        runOnUiThread(() -> {
            calling = on;
            if (on) {
                getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
            } else {
                getWindow().clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
            }
            updateService();
        });
    }

    private void updateService() {
        if (resident || calling) {
            MessageService.start(this, calling);
        } else {
            MessageService.stop(this);
        }
    }

    /** Asks once to be left running while the phone sleeps. */
    @SuppressLint("BatteryLife")
    private void askUnrestricted() {
        SharedPreferences asked = getSharedPreferences("asked", MODE_PRIVATE);
        PowerManager power = getSystemService(PowerManager.class);
        if (asked.getBoolean("battery", false)
                || power.isIgnoringBatteryOptimizations(getPackageName())) {
            return;
        }
        asked.edit().putBoolean("battery", true).apply();
        try {
            startActivity(new Intent(
                    Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS,
                    Uri.fromParts("package", getPackageName(), null)));
        } catch (ActivityNotFoundException missing) {
            Log.w(TAG, "this phone has no battery exemption screen");
        }
    }

    public boolean mayRecord() {
        if (checkSelfPermission(Manifest.permission.RECORD_AUDIO)
                == PackageManager.PERMISSION_GRANTED) {
            return true;
        }
        runOnUiThread(() -> requestPermissions(
                new String[] {Manifest.permission.RECORD_AUDIO}, ASK_MICROPHONE));
        return false;
    }

    public boolean showMessage(String title, String body, String picture, boolean silent,
            String account, String chat, String message) {
        return notifications.show(title, body, picture, silent, account, chat, message);
    }

    public void withdraw(String account, String chat, boolean call) {
        notifications.withdraw(account, chat, call);
    }

    public boolean openLink(String url) {
        return open(new Intent(Intent.ACTION_VIEW, Uri.parse(url))
                .addCategory(Intent.CATEGORY_BROWSABLE));
    }

    private boolean open(Intent intent) {
        try {
            startActivity(intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
            return true;
        } catch (ActivityNotFoundException | SecurityException refused) {
            return false;
        }
    }

    public boolean openFile(String path) {
        try {
            File file = new File(path);
            Uri uri = share(file);
            String type = type(file.getName());
            return open(new Intent(Intent.ACTION_VIEW)
                    .setDataAndType(uri, type)
                    .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION));
        } catch (IOException | IllegalArgumentException error) {
            Log.w(TAG, "could not hand over a file", error);
            return false;
        }
    }

    private static String type(String name) {
        int dot = name.lastIndexOf('.');
        String extension = dot < 0 ? "" : name.substring(dot + 1).toLowerCase(Locale.ROOT);
        if (extension.equals("log")) {
            return "text/plain";
        }
        String type = MimeTypeMap.getSingleton().getMimeTypeFromExtension(extension);
        return type == null ? "application/octet-stream" : type;
    }

    /** An address another app can read the file at once it is granted. */
    private Uri share(File file) throws IOException {
        String authority = getPackageName() + ".files";
        String path = file.getCanonicalPath();
        if (!path.startsWith(getCacheDir().getCanonicalPath() + "/")
                && !path.startsWith(new File(downloadFolder()).getCanonicalPath() + "/")) {
            File copy = new File(fresh("shared"), file.getName());
            try (InputStream from = new FileInputStream(file)) {
                copy(from, copy);
            }
            file = copy;
        }
        return FileProvider.getUriForFile(this, authority, file);
    }

    /** A new folder of its own in the cache. */
    private File fresh(String kind) throws IOException {
        File folder = new File(new File(getCacheDir(), kind), Long.toHexString(System.nanoTime()));
        if (!folder.mkdirs()) {
            throw new IOException("could not make a cache folder");
        }
        return folder;
    }

    private static void copy(InputStream from, File to) throws IOException {
        try (OutputStream out = new FileOutputStream(to)) {
            byte[] buffer = new byte[64 * 1024];
            for (int read = from.read(buffer); read >= 0; read = from.read(buffer)) {
                out.write(buffer, 0, read);
            }
        }
    }

    public String downloadFolder() {
        return new File(
                Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS),
                "ZapFast").getPath();
    }

    public boolean showDownloads() {
        return open(new Intent(android.app.DownloadManager.ACTION_VIEW_DOWNLOADS));
    }

    public String clipboardText() {
        ClipData clip = getSystemService(ClipboardManager.class).getPrimaryClip();
        if (clip == null || clip.getItemCount() == 0) {
            return null;
        }
        CharSequence text = clip.getItemAt(0).getText();
        return text == null ? null : text.toString();
    }

    public boolean setClipboardText(String text) {
        getSystemService(ClipboardManager.class)
                .setPrimaryClip(ClipData.newPlainText("ZapFast", text));
        return true;
    }

    public String clipboardFile() {
        ClipData clip = getSystemService(ClipboardManager.class).getPrimaryClip();
        if (clip == null || clip.getItemCount() == 0 || clip.getItemAt(0).getUri() == null) {
            return null;
        }
        return fetch(clip.getItemAt(0).getUri());
    }

    public boolean setClipboardFile(String path) {
        try {
            getSystemService(ClipboardManager.class).setPrimaryClip(
                    ClipData.newUri(getContentResolver(), "ZapFast", share(new File(path))));
            return true;
        } catch (IOException | RuntimeException error) {
            Log.w(TAG, "could not copy a file", error);
            return false;
        }
    }

    public void pick(int request, String type, boolean several) {
        runOnUiThread(() -> {
            Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT)
                    .addCategory(Intent.CATEGORY_OPENABLE)
                    .setType(type)
                    .putExtra(Intent.EXTRA_ALLOW_MULTIPLE, several);
            try {
                startActivityForResult(intent, request);
            } catch (ActivityNotFoundException missing) {
                nativePicked(request, new String[0]);
            }
        });
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        List<Uri> picked = new ArrayList<>();
        if (result == RESULT_OK && data != null) {
            ClipData several = data.getClipData();
            if (several != null) {
                for (int index = 0; index < several.getItemCount(); index++) {
                    picked.add(several.getItemAt(index).getUri());
                }
            } else if (data.getData() != null) {
                picked.add(data.getData());
            }
        }
        // A document may still have to be downloaded.
        new Thread(() -> {
            List<String> paths = new ArrayList<>();
            for (Uri uri : picked) {
                String path = fetch(uri);
                if (path != null) {
                    paths.add(path);
                }
            }
            nativePicked(request, paths.toArray(new String[0]));
        }).start();
    }

    /** Copies a document into the cache under its own name. */
    private String fetch(Uri uri) {
        // Another app names the document: only its own kind of address is
        // read, never a path into this app's files.
        if (!"content".equals(uri.getScheme())) {
            return null;
        }
        String name = null;
        try (Cursor cursor = getContentResolver().query(
                uri, new String[] {OpenableColumns.DISPLAY_NAME}, null, null, null)) {
            if (cursor != null && cursor.moveToFirst()) {
                name = cursor.getString(0);
            }
        } catch (RuntimeException unnamed) {
            Log.d(TAG, "a document has no name");
        }
        if (name != null) {
            name = name.replaceAll("[/\\\\\\p{Cntrl}]", "_");
        }
        if (name == null || name.isEmpty() || name.equals(".") || name.equals("..")) {
            name = "file";
        }
        if (name.indexOf('.') < 0) {
            String extension = MimeTypeMap.getSingleton()
                    .getExtensionFromMimeType(getContentResolver().getType(uri));
            if (extension != null) {
                name += "." + extension;
            }
        }
        try (InputStream from = getContentResolver().openInputStream(uri)) {
            if (from == null) {
                return null;
            }
            File file = new File(fresh("picked"), name);
            copy(from, file);
            return file.getPath();
        } catch (IOException | RuntimeException error) {
            Log.w(TAG, "could not read a document", error);
            return null;
        }
    }
}
