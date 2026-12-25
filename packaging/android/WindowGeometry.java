package @APPLICATION_ID@;

import android.graphics.Point;
import android.os.Build;
import android.view.DisplayCutout;
import android.view.RoundedCorner;
import android.view.WindowInsets;

/** Keeps UI controls inside the visible window while the world renders edge to edge. */
final class WindowGeometry {
    /** Combines overlapping obstructions on each edge in left, top, right, bottom order. */
    static int[] safeAreaInsetsPixels(WindowInsets insets, int width, int height, int bottomObstruction) {
        DisplayCutout cutout = Build.VERSION.SDK_INT >= 28 ? insets.getDisplayCutout() : null;
        int[] safe = cutout == null ? new int[4] : new int[] {
                cutout.getSafeInsetLeft(), cutout.getSafeInsetTop(),
                cutout.getSafeInsetRight(), cutout.getSafeInsetBottom()
        };
        safe[3] = Math.max(safe[3], bottomObstruction);
        if (Build.VERSION.SDK_INT >= 31 && width > 0 && height > 0) {
            for (int position = RoundedCorner.POSITION_TOP_LEFT; position <= RoundedCorner.POSITION_BOTTOM_LEFT; position++) {
                RoundedCorner corner = insets.getRoundedCorner(position);
                if (corner != null) includeCorner(safe, corner, width, height);
            }
        }
        return safe;
    }

    /** Insets both adjacent edges to the point halfway around the corner's arc. */
    private static void includeCorner(int[] safe, RoundedCorner corner, int width, int height) {
        Point center = corner.getCenter();
        int position = corner.getPosition();
        boolean left = position == RoundedCorner.POSITION_TOP_LEFT || position == RoundedCorner.POSITION_BOTTOM_LEFT;
        boolean top = position == RoundedCorner.POSITION_TOP_LEFT || position == RoundedCorner.POSITION_TOP_RIGHT;
        int diagonal = (int) Math.floor(corner.getRadius() / Math.sqrt(2.0));
        int x = left ? 0 : 2;
        int y = top ? 1 : 3;
        safe[x] = Math.max(safe[x], (left ? center.x : width - center.x) - diagonal);
        safe[y] = Math.max(safe[y], (top ? center.y : height - center.y) - diagonal);
    }
}
