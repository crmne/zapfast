package io.github.abhida.zapfast;

import android.content.ClipData;
import android.content.ClipboardManager;
import android.icu.text.BreakIterator;
import android.text.Editable;
import android.text.InputType;
import android.text.Selection;
import android.text.SpannableStringBuilder;
import android.view.KeyEvent;
import android.view.View;
import android.view.inputmethod.BaseInputConnection;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputConnection;
import android.view.inputmethod.InputMethodManager;

/**
 * The unseen view the soft keyboard types into. The interface is drawn by the
 * native half, so this holds a copy of the text field that has the focus
 * there, and reports what the keyboard changed about it; see
 * src/android/keyboard.rs. Everything here runs on the main thread.
 */
final class TextInput extends View {
    private final MainActivity activity;
    private final InputMethodManager keyboard;
    private final Editable text = new SpannableStringBuilder();

    /** What the native field holds once it has every edit sent so far. */
    private String sent = "";
    private int sentFrom;
    private int sentTo;
    private long sequence;
    private boolean secret;
    private boolean digits;
    /** Whether a text field has the focus: without one, nothing is typed. */
    private boolean editing;
    private int batches;

    TextInput(MainActivity activity) {
        super(activity);
        this.activity = activity;
        keyboard = activity.getSystemService(InputMethodManager.class);
        setFocusable(true);
        setFocusableInTouchMode(true);
        Selection.setSelection(text, 0);
    }

    void show() {
        requestFocus();
        keyboard.showSoftInput(this, 0);
    }

    void hide() {
        editing = false;
        keyboard.restartInput(this);
        keyboard.hideSoftInputFromWindow(getWindowToken(), 0);
    }

    /**
     * Takes over the native field's text. {@code applied} is the newest edit
     * it includes; when the keyboard has typed since, the next call has more.
     * {@code from} and {@code to} count characters, not UTF-16 units.
     */
    void sync(long applied, String value, int from, int to, boolean secret, boolean digits,
            boolean moved) {
        if (applied < sequence && !moved) {
            return;
        }
        // The native half does not say what a password field holds.
        if (secret && !moved && this.secret) {
            return;
        }
        int start = value.offsetByCodePoints(0, Math.min(from, value.codePointCount(0, value.length())));
        int end = value.offsetByCodePoints(0, Math.min(to, value.codePointCount(0, value.length())));
        boolean replaced = !value.contentEquals(text);
        boolean restart = replaced || moved || !editing || secret != this.secret
                || digits != this.digits;
        this.secret = secret;
        this.digits = digits;
        editing = true;
        if (replaced) {
            BaseInputConnection.removeComposingSpans(text);
            text.replace(0, text.length(), value);
        }
        if (Selection.getSelectionStart(text) != start || Selection.getSelectionEnd(text) != end) {
            Selection.setSelection(text, start, end);
        }
        sent = value;
        sentFrom = start;
        sentTo = end;
        if (restart) {
            keyboard.restartInput(this);
        } else {
            tellKeyboard();
        }
        if (moved) {
            show();
        }
    }

    private void tellKeyboard() {
        keyboard.updateSelection(
                this,
                Selection.getSelectionStart(text),
                Selection.getSelectionEnd(text),
                BaseInputConnection.getComposingSpanStart(text),
                BaseInputConnection.getComposingSpanEnd(text));
    }

    /** Cursor steps from one place in {@code in} to another. */
    private static int steps(String in, int from, int to) {
        if (from == to) {
            return 0;
        }
        BreakIterator characters = BreakIterator.getCharacterInstance();
        characters.setText(in);
        int low = Math.min(from, to);
        int high = Math.max(from, to);
        int count = 0;
        for (int at = characters.following(low);
                at != BreakIterator.DONE && at <= high;
                at = characters.next()) {
            count++;
        }
        return to < from ? -count : count;
    }

    /** Reports how the text differs from what the native half has. */
    private void flush() {
        if (batches > 0) {
            return;
        }
        String now = text.toString();
        int cursor = Math.max(0, Selection.getSelectionEnd(text));
        boolean collapsed = cursor == Selection.getSelectionStart(text);
        if (now.equals(sent)) {
            if (cursor != sentTo && collapsed) {
                activity.edit(++sequence, steps(sent, sentTo, cursor), 0, "", 0);
                sentFrom = cursor;
                sentTo = cursor;
            }
        } else if (sentFrom != sentTo
                && now.length() >= sentFrom + sent.length() - sentTo
                && now.startsWith(sent.substring(0, sentFrom))
                && now.endsWith(sent.substring(sentTo))) {
            // What was selected is replaced, as typing over it does natively.
            int end = now.length() - (sent.length() - sentTo);
            String typed = now.substring(sentFrom, end);
            if (typed.isEmpty()) {
                activity.key(++sequence, KeyEvent.KEYCODE_DEL);
            } else {
                activity.edit(++sequence, 0, 0, typed, steps(now, end, cursor));
            }
            sent = now;
            sentFrom = cursor;
            sentTo = cursor;
        } else {
            int same = 0;
            int most = Math.min(sent.length(), now.length());
            while (same < most && sent.charAt(same) == now.charAt(same)) {
                same++;
            }
            if (same > 0 && Character.isHighSurrogate(now.charAt(same - 1))) {
                same--;
            }
            int tail = 0;
            while (tail < most - same
                    && sent.charAt(sent.length() - 1 - tail) == now.charAt(now.length() - 1 - tail)) {
                tail++;
            }
            if (tail > 0 && Character.isLowSurrogate(now.charAt(now.length() - tail))) {
                tail--;
            }
            int oldEnd = sent.length() - tail;
            int newEnd = now.length() - tail;
            activity.edit(
                    ++sequence,
                    steps(sent, sentTo, oldEnd),
                    sent.codePointCount(same, oldEnd),
                    now.substring(same, newEnd),
                    steps(now, newEnd, cursor));
            sent = now;
            sentFrom = cursor;
            sentTo = cursor;
        }
        tellKeyboard();
    }

    @Override
    public boolean onCheckIsTextEditor() {
        return editing;
    }

    @Override
    public InputConnection onCreateInputConnection(EditorInfo info) {
        if (!editing) {
            return null;
        }
        info.inputType = digits
                ? InputType.TYPE_CLASS_PHONE
                : secret
                ? InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PASSWORD
                : InputType.TYPE_CLASS_TEXT
                        | InputType.TYPE_TEXT_FLAG_MULTI_LINE
                        | InputType.TYPE_TEXT_FLAG_CAP_SENTENCES
                        | InputType.TYPE_TEXT_FLAG_AUTO_CORRECT;
        info.imeOptions = EditorInfo.IME_FLAG_NO_EXTRACT_UI | EditorInfo.IME_FLAG_NO_FULLSCREEN;
        info.initialSelStart = Selection.getSelectionStart(text);
        info.initialSelEnd = Selection.getSelectionEnd(text);
        info.setInitialSurroundingText(text);
        batches = 0;
        return new Connection();
    }

    private final class Connection extends BaseInputConnection {
        Connection() {
            super(TextInput.this, true);
        }

        @Override
        public Editable getEditable() {
            return text;
        }

        @Override
        public boolean beginBatchEdit() {
            batches++;
            return true;
        }

        @Override
        public boolean endBatchEdit() {
            if (batches > 0) {
                batches--;
            }
            flush();
            return batches > 0;
        }

        @Override
        public boolean commitText(CharSequence typed, int cursor) {
            boolean done = super.commitText(typed, cursor);
            flush();
            return done;
        }

        @Override
        public boolean setComposingText(CharSequence typed, int cursor) {
            boolean done = super.setComposingText(typed, cursor);
            flush();
            return done;
        }

        @Override
        public boolean finishComposingText() {
            boolean done = super.finishComposingText();
            flush();
            return done;
        }

        @Override
        public boolean setSelection(int start, int end) {
            boolean done = super.setSelection(start, end);
            flush();
            return done;
        }

        @Override
        public boolean deleteSurroundingText(int before, int after) {
            if (nothingToDelete(before, after)) {
                activity.key(++sequence, KeyEvent.KEYCODE_DEL);
                return true;
            }
            boolean done = super.deleteSurroundingText(before, after);
            flush();
            return done;
        }

        @Override
        public boolean deleteSurroundingTextInCodePoints(int before, int after) {
            if (nothingToDelete(before, after)) {
                activity.key(++sequence, KeyEvent.KEYCODE_DEL);
                return true;
            }
            boolean done = super.deleteSurroundingTextInCodePoints(before, after);
            flush();
            return done;
        }

        /** The copy may be shorter than the field it stands for. */
        private boolean nothingToDelete(int before, int after) {
            return before > 0 && after == 0 && Selection.getSelectionStart(text) <= 0
                    && Selection.getSelectionEnd(text) <= 0;
        }

        @Override
        public boolean sendKeyEvent(KeyEvent event) {
            if (event.getAction() != KeyEvent.ACTION_DOWN) {
                return true;
            }
            int typed = event.getUnicodeChar();
            boolean control = Character.isISOControl(typed);
            if (typed != 0 && !control
                    && Character.isValidCodePoint(typed)) {
                return commitText(new String(Character.toChars(typed)), 1);
            }
            flush();
            activity.key(++sequence, event.getKeyCode());
            return true;
        }

        @Override
        public boolean performEditorAction(int action) {
            activity.key(++sequence, KeyEvent.KEYCODE_ENTER);
            return true;
        }

        @Override
        public boolean performContextMenuAction(int id) {
            if (id != android.R.id.paste && id != android.R.id.pasteAsPlainText) {
                return false;
            }
            ClipData clip = activity.getSystemService(ClipboardManager.class).getPrimaryClip();
            if (clip == null || clip.getItemCount() == 0) {
                return false;
            }
            CharSequence pasted = clip.getItemAt(0).coerceToText(activity);
            return pasted != null && commitText(pasted.toString(), 1);
        }
    }
}
