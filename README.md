# Image Viewer

A native Rust image viewer for Windows, macOS and Linux, built with egui.

## Run

Install the Rust toolchain, then run `cargo build --release`. Take the release 
file at target/release/image_viewer(.exe). The viewer starts empty; choose a
folder with **Open folder**. The picker starts in Downloads, or in the current
folder (or one of its first three accessible parents) if a folder is open.
Supported formats include JPEG, PNG, WebP, GIF, BMP, TIFF and AVIF.
Subfolder scanning and folder watching can be changed in the toolbar.

Release downloads include the standalone binaries, a zipped macOS app, and
Linux AppImages. The app bundle and AppImages include desktop icons; Linux
desktop integration may require an AppImage integration tool. AppImages require
FUSE and use system libraries from a compatible Linux distribution.

Use the sidebar to select images and drag thumbnails within a folder group to
set a manual order. Sorting and other preferences are saved in the platform's
configuration directory. Manual ordering uses paths relative to the selected
folder and survives rescans and restarts.

Right-click an image or its thumbnail to copy the image, copy its absolute
path, or open its containing folder. **View options** also has shortcuts to
open the current folder and the configuration folder.

## Controls

- **+**, **−** or **Ctrl + + / =**, **Ctrl + -**: zoom in or out.
- **100%** or **Ctrl + 0**: reset to original pixel size.
- **Fit** or **F**: fit to screen. The toolbar also offers fit width, fit
  height and original size.
- **Ctrl + mouse wheel**: zoom towards the cursor.
- **Left mouse button + drag**: pan the image.
- **Left / A**, **Right / D**, **Home**, **End**: navigate images.
- **F2**: toggle toolbar; **F3**: toggle sidebar; **F11**: toggle fullscreen.

Continuous mode keeps zoom separately for each image. Single-image mode
preserves zoom between images by default; enable **Reset zoom on new image**
under **View options** to reset it on navigation.

## Startup integration

Use **View options → Start at login**, or run the built executable with
`--on-startup-toggle`, to change login startup registration. This changes the
current user's startup configuration. The executable must remain at its
current path.

## Resource limits

Image loading runs on two background workers. Thumbnail and full-resolution
texture caches are bounded to 24 MiB and 128 MiB respectively, with up to
256 thumbnails and four full images. Full-resolution images exceeding 128 MiB
in RGBA form are not loaded; when possible, a clearly labeled thumbnail
preview is shown instead. Decoding and texture uploads can temporarily require
additional memory. Other decoder limits may also prevent previews of very
large images. Copying an image uses the same full-resolution size limit.

Run `cargo test` to test the application. Windows builds and tests have been
checked; Linux and macOS builds and desktop behavior have not been verified.
