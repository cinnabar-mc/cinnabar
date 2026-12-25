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
            Api31.includeCorners(safe, insets, width, height);
        }
        return safe;
    }

    /** Keep RoundedCorner references out of the class loaded on older devices. */
    private static final class Api31 {
        private static final int[] POSITIONS = {
                RoundedCorner.POSITION_TOP_LEFT, RoundedCorner.POSITION_TOP_RIGHT,
                RoundedCorner.POSITION_BOTTOM_LEFT, RoundedCorner.POSITION_BOTTOM_RIGHT
        };

        static void includeCorners(int[] safe, WindowInsets insets, int width, int height) {
            for (int position : POSITIONS) {
                RoundedCorner corner = insets.getRoundedCorner(position);
                if (corner == null || corner.getRadius() <= 0) continue;
                Point center = corner.getCenter();
                int radius = corner.getRadius();
                boolean left = position == RoundedCorner.POSITION_TOP_LEFT || position == RoundedCorner.POSITION_BOTTOM_LEFT;
                boolean top = position == RoundedCorner.POSITION_TOP_LEFT || position == RoundedCorner.POSITION_TOP_RIGHT;
                // Protect the midpoint of the arc. During resize the decor can still
                // have its old size, but a corner extends at most one radius inward.
                int diagonal = (int) Math.floor(radius / Math.sqrt(2.0));
                int x = left ? 0 : 2;
                int y = top ? 1 : 3;
                int dx = Math.min(radius, left ? center.x : width - center.x);
                int dy = Math.min(radius, top ? center.y : height - center.y);
                safe[x] = Math.max(safe[x], dx - diagonal);
                safe[y] = Math.max(safe[y], dy - diagonal);
            }
        }
    }
}
