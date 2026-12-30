// Images for a request's prompt.

use std::fmt;

/// An image to send with a request's prompt, for
/// [`Request::images`](crate::Request::images).
///
/// It borrows the encoded bytes of an image file in any format the system
/// reads, for example PNG, JPEG, or HEIC. The bindings apply the orientation
/// the file records, and scale an image down to 2048 pixels on its longest
/// side. A request refuses an image of more than 150 million pixels.
///
/// A file sends one picture: the main one of a HEIC file, and the first page
/// or frame of a TIFF or an animated GIF. Transparent parts are sent as white,
/// so give a light picture on a transparent background a dark one first.
///
/// A file that is cut short, by a partial download for example, can still
/// decode, with its missing part blank. The bindings do not detect that.
#[derive(Clone)]
pub struct Image<'a> {
    bytes: &'a [u8],
}

impl<'a> Image<'a> {
    /// An image from the encoded bytes of an image file. They are decoded when
    /// the request runs.
    pub fn new(bytes: &'a [u8]) -> Self {
        Self { bytes }
    }

    pub(crate) fn bytes(&self) -> &'a [u8] {
        self.bytes
    }
}

impl fmt::Debug for Image<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Image")
            .field("len", &self.bytes.len())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_leaves_the_bytes_out() {
        let shown = format!("{:?}", Image::new(&[201, 202, 203]));
        assert_eq!(shown, "Image { len: 3, .. }");
    }
}
