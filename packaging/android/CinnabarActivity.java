package @APPLICATION_ID@;

import android.app.NativeActivity;
import android.content.Intent;
import android.graphics.Rect;
import android.hardware.Sensor;
import android.hardware.SensorEvent;
import android.hardware.SensorEventListener;
import android.hardware.SensorManager;
import android.hardware.input.InputManager;
import android.os.Build;
import android.os.Bundle;
import android.view.Display;
import android.view.InputDevice;
import android.view.MotionEvent;
import android.view.Surface;
import android.view.SurfaceHolder;
import android.view.View;
import android.view.WindowInsets;
import android.view.WindowManager;
import java.util.HashSet;
import java.util.Set;

/** Hosts the client, whose JSON-UI engine draws every game screen. */
public final class CinnabarActivity extends NativeActivity {
    private volatile int[] safeAreaInsets = new int[4];
    private StartupScreen startup;
    private volatile boolean startupActive;
    private volatile long startupGeneration;
    private ImmersiveMode immersiveMode;
    private volatile boolean pointerCaptureWanted;
    private final Set<Integer> physicalMice = new HashSet<>();
    private final Set<Integer> physicalKeyboards = new HashSet<>();
    private int lastReportedMice = -1;
    private int lastReportedKeyboards = -1;
    private int mLastButtonState = 0;
    private InputManager.InputDeviceListener inputDeviceListener;
    private Surface gameSurface;
    private float frameRateLimit;

    @Override protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        if (Build.VERSION.SDK_INT >= 28) {
            WindowManager.LayoutParams attributes = getWindow().getAttributes();
            attributes.layoutInDisplayCutoutMode =
                    WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES;
            getWindow().setAttributes(attributes);
        }
        FilePicker.attach(this);
        startup = new StartupScreen(this);
        addContentView(startup, new android.view.ViewGroup.LayoutParams(
                android.view.ViewGroup.LayoutParams.MATCH_PARENT, android.view.ViewGroup.LayoutParams.MATCH_PARENT));
        getWindow().setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_NOTHING);
        immersiveMode = new ImmersiveMode(getWindow());
        final View decor = getWindow().getDecorView();
        decor.setOnApplyWindowInsetsListener((view, insets) -> {
            updateWindowGeometry(decor, insets);
            return view.onApplyWindowInsets(insets);
        });
        decor.getViewTreeObserver().addOnGlobalLayoutListener(() ->
                updateWindowGeometry(decor, decor.getRootWindowInsets()));
        decor.requestApplyInsets();
        if (Build.VERSION.SDK_INT >= 26) {
            decor.setOnCapturedPointerListener((view, event) -> {
                int action = event.getActionMasked();
                if (action == MotionEvent.ACTION_MOVE) {
                    // Each sample, including batched history, is one displacement. Mice report
                    // it on the relative axes; a captured mouse (SOURCE_MOUSE_RELATIVE) that
                    // leaves them empty reports it through getX and getY instead.
                    final boolean relativeSource =
                            event.isFromSource(InputDevice.SOURCE_MOUSE_RELATIVE);
                    final int history = event.getHistorySize();
                    float dx = 0.0f;
                    float dy = 0.0f;
                    for (int i = 0; i <= history; i++) {
                        final boolean current = i == history;
                        float sx = current
                                ? event.getAxisValue(MotionEvent.AXIS_RELATIVE_X)
                                : event.getHistoricalAxisValue(MotionEvent.AXIS_RELATIVE_X, i);
                        float sy = current
                                ? event.getAxisValue(MotionEvent.AXIS_RELATIVE_Y)
                                : event.getHistoricalAxisValue(MotionEvent.AXIS_RELATIVE_Y, i);
                        if (sx == 0.0f && sy == 0.0f && relativeSource) {
                            sx = current ? event.getX() : event.getHistoricalX(i);
                            sy = current ? event.getY() : event.getHistoricalY(i);
                        }
                        dx += sx;
                        dy += sy;
                    }
                    if (dx != 0.0f || dy != 0.0f) {
                        try {
                            nativeOnMouseMotion(dx, dy);
                        } catch (UnsatisfiedLinkError e) {
                            // Ignored
                        }
                    }
                    return true;
                }
                if (action == MotionEvent.ACTION_SCROLL) {
                    float vscroll = event.getAxisValue(MotionEvent.AXIS_VSCROLL);
                    float hscroll = event.getAxisValue(MotionEvent.AXIS_HSCROLL);
                    try {
                        nativeOnMouseScroll(vscroll, hscroll);
                    } catch (UnsatisfiedLinkError e) {
                        // Ignored
                    }
                    return true;
                }
                dispatchMouseButtonDiff(event.getButtonState(), event.getMetaState());
                return true;
            });
        }
        final InputManager im = (InputManager) getSystemService(INPUT_SERVICE);
        if (im != null) {
            inputDeviceListener = new InputManager.InputDeviceListener() {
                @Override public void onInputDeviceAdded(int deviceId) { handleDeviceAdded(deviceId); }
                @Override public void onInputDeviceRemoved(int deviceId) { handleDeviceRemoved(deviceId); }
                @Override public void onInputDeviceChanged(int deviceId) { handleDeviceChanged(deviceId); }
            };
            im.registerInputDeviceListener(inputDeviceListener, null);
            initConnectedDevices(im);
        }
    }

    @Override protected void onResume() {
        startupGeneration++;
        startupActive = true;
        super.onResume();
        motion.resume();
        immersiveMode.restore();
        notifyDeviceStateChanged();
    }

    @Override public void onWindowFocusChanged(boolean hasFocus) {
        super.onWindowFocusChanged(hasFocus);
        // Android releases pointer capture when the window loses focus.
        if (hasFocus) {
            applyPointerCapture();
        } else {
            clearHeldMouseButtons();
        }
    }

    /**
     * Native gameplay asks for mouse capture while it owns the pointer, so the mouse reports
     * relative motion for looking around and its cursor stays hidden.
     */
    public void setPointerCaptureWanted(boolean wanted) {
        pointerCaptureWanted = wanted;
        runOnUiThread(this::applyPointerCapture);
    }

    private void applyPointerCapture() {
        if (isFinishing() || isDestroyed()) return;
        View decor = getWindow().getDecorView();
        if (pointerCaptureWanted && hasWindowFocus()) {
            decor.requestPointerCapture();
        } else if (decor.hasPointerCapture()) {
            decor.releasePointerCapture();
        }
    }

    @Override protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        if (!FilePicker.onResult(requestCode, resultCode, data)) {
            super.onActivityResult(requestCode, resultCode, data);
        }
    }

    @Override protected void onPause() {
        motion.pause();
        startupActive = false;
        startupGeneration++;
        clearHeldMouseButtons();
        super.onPause();
    }

    /** Native startup reports work on its own thread; only the activity thread owns views. */
    public void startupProgress(String message, long generation) {
        final boolean active = startupActive;
        runOnUiThread(() -> {
            if (active && startupActive && generation == startupGeneration
                    && !isFinishing() && !isDestroyed() && startup != null) startup.update(message);
        });
    }

    /** Lets native rendering invalidate readiness even when a pause preserves its surface. */
    public long startupGeneration() { return startupGeneration; }

    /** Keeps a native startup failure readable until the player closes the activity. */
    public void startupFailed(String message) {
        runOnUiThread(() -> {
            if (isFinishing() || isDestroyed()) return;
            startupActive = false;
            new android.app.AlertDialog.Builder(this)
                    .setTitle("@PRODUCT_NAME@ failed")
                    .setMessage(message)
                    .setPositiveButton("Close", (dialog, which) -> finish())
                    .setOnCancelListener(dialog -> finish())
                    .show();
        });
    }

    /** Publishes UI obstructions while leaving the rendering surface at full size. */
    private void updateWindowGeometry(View decor, WindowInsets insets) {
        if (insets == null) return;
        final int bottomObstruction;
        if (Build.VERSION.SDK_INT >= 30) {
            bottomObstruction = insets.getInsets(
                    WindowInsets.Type.ime() | WindowInsets.Type.systemBars()).bottom;
            immersiveMode.keyboardVisibilityChanged(insets.isVisible(WindowInsets.Type.ime()));
        } else {
            Rect visible = new Rect();
            int[] location = new int[2];
            decor.getWindowVisibleDisplayFrame(visible);
            decor.getLocationOnScreen(location);
            bottomObstruction = Math.max(0, location[1] + decor.getHeight() - visible.bottom);
            immersiveMode.keyboardVisibilityChanged(bottomObstruction > insets.getStableInsetBottom());
        }
        safeAreaInsets = WindowGeometry.safeAreaInsetsPixels(insets, decor.getWidth(), decor.getHeight(), bottomObstruction);
    }

    /** Returns the copied plain text, or null when there is none or it is longer than a code. */
    public String readTouchLayoutCode(int maximumLength) {
        android.content.ClipboardManager clipboard =
                getSystemService(android.content.ClipboardManager.class);
        android.content.ClipData clip = clipboard == null ? null : clipboard.getPrimaryClip();
        if (clip == null || clip.getItemCount() == 0) {
            return null;
        }
        CharSequence text = clip.getItemAt(0).getText();
        return text != null && text.length() <= maximumLength ? text.toString() : null;
    }

    /** Copies the full text and returns whether the clipboard was available. */
    public boolean copyPlainText(String label, String text) {
        android.content.ClipboardManager clipboard =
                getSystemService(android.content.ClipboardManager.class);
        if (clipboard == null) {
            return false;
        }
        clipboard.setPrimaryClip(android.content.ClipData.newPlainText(label, text));
        return true;
    }

    /** Returns a left, top, right, bottom snapshot in physical surface pixels. */
    public int[] safeAreaInsetsPixels() {
        return safeAreaInsets;
    }

    /** A new surface has no frame-rate request, and a resize can follow a display-mode change. */
    @Override public void surfaceChanged(SurfaceHolder holder, int format, int width, int height) {
        super.surfaceChanged(holder, format, width, height);
        gameSurface = holder.getSurface();
        requestDisplayRate();
    }

    /** Sets the player's frame-rate limit in hertz, or 0 for none. Called from the native thread. */
    public void setFrameRateLimit(float hertz) {
        runOnUiThread(() -> {
            frameRateLimit = hertz;
            requestDisplayRate();
        });
    }

    /**
     * Asks Android 11 and later to run the display at its highest rate for the current
     * resolution, or at the player's limit when that is lower.
     */
    private void requestDisplayRate() {
        if (Build.VERSION.SDK_INT < 30 || gameSurface == null || !gameSurface.isValid()) return;
        Display display = getWindowManager().getDefaultDisplay();
        Display.Mode current = display.getMode();
        float rate = current.getRefreshRate();
        for (Display.Mode mode : display.getSupportedModes()) {
            if (mode.getPhysicalWidth() == current.getPhysicalWidth()
                    && mode.getPhysicalHeight() == current.getPhysicalHeight()) {
                rate = Math.max(rate, mode.getRefreshRate());
            }
        }
        if (frameRateLimit > 0.0f) rate = Math.min(rate, frameRateLimit);
        gameSurface.setFrameRate(rate, Surface.FRAME_RATE_COMPATIBILITY_DEFAULT);
    }

    /** The display's current refresh rate, so system limits such as Battery Saver's apply. */
    public int displayRefreshMillihertz() {
        return Math.round(getWindowManager().getDefaultDisplay().getRefreshRate() * 1000);
    }

    @Override protected void onDestroy() {
        motion.pause();
        if (inputDeviceListener != null) {
            final InputManager im = (InputManager) getSystemService(INPUT_SERVICE);
            if (im != null) im.unregisterInputDeviceListener(inputDeviceListener);
        }
        // The native loop never returns on destroy, which NativeActivity's teardown waits for,
        // and Bevy cannot start twice in one process anyway.
        android.os.Process.killProcess(android.os.Process.myPid());
        super.onDestroy();
    }

    /** Distinguishes physical mice from touchscreens, virtual devices, and trackpads. */
    static boolean isPhysicalMouse(InputDevice dev) {
        if (dev == null || dev.isVirtual() || dev.getId() <= 0) return false;
        final int sources = dev.getSources();
        return (sources & InputDevice.SOURCE_MOUSE) == InputDevice.SOURCE_MOUSE
                || (sources & InputDevice.SOURCE_MOUSE_RELATIVE) == InputDevice.SOURCE_MOUSE_RELATIVE;
    }

    /** Distinguishes real physical alphanumeric keyboards from virtual IMEs and hardware buttons. */
    static boolean isPhysicalKeyboard(InputDevice dev) {
        if (dev == null || dev.isVirtual() || dev.getId() <= 0) return false;
        final int sources = dev.getSources();
        final boolean hasKeyboard = (sources & InputDevice.SOURCE_KEYBOARD) == InputDevice.SOURCE_KEYBOARD;
        final boolean isAlphabetic = dev.getKeyboardType() == InputDevice.KEYBOARD_TYPE_ALPHABETIC;
        return hasKeyboard && isAlphabetic;
    }

    private void handleDeviceAdded(int deviceId) {
        final InputManager im = (InputManager) getSystemService(INPUT_SERVICE);
        if (im == null) return;
        final InputDevice dev = im.getInputDevice(deviceId);
        if (dev == null) return;
        boolean changed = false;
        if (isPhysicalMouse(dev)) {
            changed |= physicalMice.add(deviceId);
        }
        if (isPhysicalKeyboard(dev)) {
            changed |= physicalKeyboards.add(deviceId);
        }
        if (changed) notifyDeviceStateChanged();
    }

    private void handleDeviceRemoved(int deviceId) {
        final boolean changed = physicalMice.remove(deviceId) | physicalKeyboards.remove(deviceId);
        if (changed) notifyDeviceStateChanged();
    }

    private void handleDeviceChanged(int deviceId) {
        physicalMice.remove(deviceId);
        physicalKeyboards.remove(deviceId);
        final InputManager im = (InputManager) getSystemService(INPUT_SERVICE);
        final InputDevice dev = im == null ? null : im.getInputDevice(deviceId);
        if (isPhysicalMouse(dev)) physicalMice.add(deviceId);
        if (isPhysicalKeyboard(dev)) physicalKeyboards.add(deviceId);
        // Publishes removals too, when the device no longer qualifies; unchanged counts are skipped.
        notifyDeviceStateChanged();
    }

    private void initConnectedDevices(InputManager im) {
        final int[] ids = im.getInputDeviceIds();
        for (int id : ids) {
            final InputDevice dev = im.getInputDevice(id);
            if (dev != null) {
                if (isPhysicalMouse(dev)) physicalMice.add(id);
                if (isPhysicalKeyboard(dev)) physicalKeyboards.add(id);
            }
        }
        notifyDeviceStateChanged();
    }

    private void notifyDeviceStateChanged() {
        final int mice = physicalMice.size();
        final int keyboards = physicalKeyboards.size();
        if (mice != lastReportedMice || keyboards != lastReportedKeyboards) {
            lastReportedMice = mice;
            lastReportedKeyboards = keyboards;
            try {
                nativeOnDeviceStateChange(mice, keyboards);
            } catch (UnsatisfiedLinkError e) {
                // In case activity starts before native library methods are bound
            }
        }
    }

    @Override public void onPointerCaptureChanged(boolean hasCapture) {
        super.onPointerCaptureChanged(hasCapture);
        try {
            nativeOnPointerCaptureChange(hasCapture);
        } catch (UnsatisfiedLinkError e) {
            // Ignored if called during early teardown
        }
        if (!hasCapture) {
            clearHeldMouseButtons();
        }
    }

    // Touchscreen and stylus sources share SOURCE_MOUSE's pointer class bit, so only a full
    // source match identifies a mouse.
    @Override public boolean dispatchTouchEvent(MotionEvent ev) {
        if (ev.isFromSource(InputDevice.SOURCE_MOUSE)) {
            handleMouseMotionEvent(ev);
            return true;
        }
        return super.dispatchTouchEvent(ev);
    }

    @Override public boolean onGenericMotionEvent(MotionEvent event) {
        if (event.isFromSource(InputDevice.SOURCE_MOUSE)) {
            handleMouseMotionEvent(event);
            return true;
        }
        return super.onGenericMotionEvent(event);
    }

    private void handleMouseMotionEvent(MotionEvent event) {
        int action = event.getActionMasked();
        if (action == MotionEvent.ACTION_SCROLL) {
            float vscroll = event.getAxisValue(MotionEvent.AXIS_VSCROLL);
            float hscroll = event.getAxisValue(MotionEvent.AXIS_HSCROLL);
            try {
                nativeOnMouseScroll(vscroll, hscroll);
            } catch (UnsatisfiedLinkError e) {
                // Ignored if called before native binding
            }
            return;
        }
        // Uncaptured positions are absolute: they place the UI cursor, ahead of any button change
        // at that position, and never turn the camera.
        try {
            nativeOnMouseCursor(event.getX(), event.getY());
        } catch (UnsatisfiedLinkError e) {
            // Ignored if called before native binding
        }
        if (action == MotionEvent.ACTION_HOVER_MOVE) {
            return;
        }
        dispatchMouseButtonDiff(event.getButtonState(), event.getMetaState());
    }

    public void setPointerCaptureEnabled(boolean enabled) {
        runOnUiThread(() -> {
            if (Build.VERSION.SDK_INT >= 26) {
                View decor = getWindow().getDecorView();
                if (decor == null) return;
                if (enabled) {
                    decor.requestPointerCapture();
                } else {
                    decor.releasePointerCapture();
                }
            }
        });
    }

    private void dispatchMouseButtonDiff(int currentButtonState, int metaState) {
        int changed = currentButtonState ^ mLastButtonState;
        if (changed == 0) return;

        for (int i = 0; i < 5; i++) {
            int mask = 1 << i;
            if ((changed & mask) != 0) {
                boolean pressed = (currentButtonState & mask) != 0;
                try {
                    nativeOnMouseButton(mask, pressed, metaState);
                } catch (UnsatisfiedLinkError e) {
                    // Ignored if called before native binding
                }
            }
        }
        mLastButtonState = currentButtonState;
    }

    public void clearHeldMouseButtons() {
        if (mLastButtonState != 0) {
            dispatchMouseButtonDiff(0, 0);
        }
    }

    private final Motion motion = new Motion();

    /** Called once per demand transition by the native game loop. */
    public void refreshGyro() {
        runOnUiThread(motion::refresh);
    }

    /** The activity thread owns registration and timestamps for each foreground interval. */
    private final class Motion implements SensorEventListener {
        private SensorManager manager;
        private Sensor gyro, gravity;
        private boolean resumed, listening, hasGravity;
        private float gx, gy, gz;
        private long lastTime;

        void resume() {
            manager = (SensorManager) getSystemService(SENSOR_SERVICE);
            if (manager == null) return;
            gyro = manager.getDefaultSensor(Sensor.TYPE_GYROSCOPE);
            if (gyro == null) gyro = manager.getDefaultSensor(Sensor.TYPE_GYROSCOPE_UNCALIBRATED);
            gravity = manager.getDefaultSensor(Sensor.TYPE_GRAVITY);
            if (gravity == null) gravity = manager.getDefaultSensor(Sensor.TYPE_ACCELEROMETER);
            resumed = true;
            try {
                nativeSetGyroAvailable(gyro != null);
                refresh();
            } catch (UnsatisfiedLinkError ignored) {
                pause();
            }
        }

        void pause() {
            resumed = false;
            stop();
        }

        private void stop() {
            if (listening) manager.unregisterListener(this);
            listening = hasGravity = false;
            gx = gy = gz = 0f;
            lastTime = 0;
        }

        void refresh() {
            try {
                if (!resumed || gyro == null || !nativeIsGyroActive()) {
                    stop();
                } else if (!listening) {
                    listening = manager.registerListener(this, gyro, SensorManager.SENSOR_DELAY_FASTEST);
                    if (listening && gravity != null) {
                        manager.registerListener(this, gravity, SensorManager.SENSOR_DELAY_FASTEST);
                    }
                    nativeSetGyroAvailable(listening);
                }
            } catch (SecurityException | UnsatisfiedLinkError ignored) {
                stop();
                try { nativeSetGyroAvailable(false); } catch (UnsatisfiedLinkError unavailable) {}
            }
        }

        @Override public void onAccuracyChanged(Sensor sensor, int accuracy) {}

        @Override public void onSensorChanged(SensorEvent event) {
            if (!listening) return;
            if (event.sensor == gravity) {
                float x = event.values[0], y = event.values[1], z = event.values[2];
                if (!Float.isFinite(x) || !Float.isFinite(y) || !Float.isFinite(z)) return;
                // Low-pass accelerometer readings when no fused gravity sensor exists.
                float blend = hasGravity && gravity.getType() == Sensor.TYPE_ACCELEROMETER ? 0.08f : 1f;
                gx += blend * (x - gx);
                gy += blend * (y - gy);
                gz += blend * (z - gz);
                hasGravity = true;
                return;
            }
            if (event.sensor != gyro) return;
            long previous = lastTime;
            lastTime = event.timestamp;
            if (previous == 0 || lastTime <= previous) return;
            try {
                if (!nativeIsGyroActive()) {
                    stop();
                    return;
                }
                Display display = getWindow().getDecorView().getDisplay();
                if (display != null) {
                    nativeOnGyroSample(event.values[0], event.values[1], event.values[2],
                            hasGravity, gx, gy, gz, lastTime - previous, display.getRotation());
                }
            } catch (UnsatisfiedLinkError ignored) {
                stop();
            }
        }
    }

    private static native void nativeSetGyroAvailable(boolean available);
    private static native boolean nativeIsGyroActive();
    private static native void nativeOnGyroSample(float rx, float ry, float rz, boolean hasGravity,
            float gx, float gy, float gz, long dtNanos, int rotation);
    private static native void nativeOnDeviceStateChange(int physicalMice, int physicalKeyboards);
    private static native void nativeOnMouseMotion(float dx, float dy);
    private static native void nativeOnMouseButton(int buttonMask, boolean pressed, int metaState);
    private static native void nativeOnMouseScroll(float vscroll, float hscroll);
    private static native void nativeOnMouseCursor(float x, float y);
    private static native void nativeOnPointerCaptureChange(boolean hasCapture);
}
