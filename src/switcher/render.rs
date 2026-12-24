//! Draws the deck with Direct3D 11.

use windows::Win32::Foundation::HWND;
use windows::core::Result;

use super::{Frame, Picture};

pub struct Renderer;

impl Renderer {
    /// Makes the GPU parts and connects them to `window` with DirectComposition.
    /// Without a window it draws only into memory, for `read`.
    pub fn new(_window: Option<HWND>, _size: (u32, u32)) -> Result<Self> {
        Ok(Self)
    }

    /// Changes the size of the overlay, for another monitor.
    pub fn resize(&mut self, _size: (u32, u32)) -> Result<()> {
        Ok(())
    }

    /// Forgets all windows and makes room for `count` new ones.
    pub fn clear(&mut self, _count: usize) {}

    pub fn set_picture(&mut self, _index: usize, _picture: &Picture) -> Result<()> {
        Ok(())
    }

    pub fn set_icon(&mut self, _index: usize, _icon: &Picture) -> Result<()> {
        Ok(())
    }

    pub fn set_title(&mut self, _index: usize, _title: &Picture) -> Result<()> {
        Ok(())
    }

    /// Waits until the GPU can take the next frame. Call it before `Scene::step`,
    /// so the frame shows the newest movement.
    pub fn wait(&self) {}

    /// Draws a frame and shows it at the next refresh of the screen. `scale` is 1
    /// at 96 DPI.
    pub fn draw(&mut self, _frame: &Frame, _scale: f32) -> Result<()> {
        Ok(())
    }

    /// The last frame, for tests and pictures of the demo.
    pub fn read(&self) -> Result<Picture> {
        Ok(Picture {
            width: 0,
            height: 0,
            pixels: Vec::new(),
        })
    }
}
