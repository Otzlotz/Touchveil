// SPDX-License-Identifier: MIT OR Apache-2.0

package touchveil;

/**
 * A GPU buffer of a GPU surface to render the next frame into: width × height pixels, DRM
 * format {@code fourcc} (DRM_FORMAT_ABGR8888: bytes R, G, B, A), one plane at {@code offset}
 * with rows {@code stride} bytes apart, row 0 at the top. The layout is {@code modifier}:
 * linear (0) where the GPU can render into that, else the driver's own (NVIDIA), so always
 * pass it on when importing.
 * Import each {@code id} once and keep it; {@code fd} belongs to the surface (do not close
 * it).
 */
public record GpuBuffer(int id, int fd, int width, int height, int stride, int offset, int fourcc,
        long modifier) {}
