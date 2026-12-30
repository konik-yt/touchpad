//! What the app and the process of View 2 send each other over its pipes. The
//! small pictures of windows go only this way, never to a disk or a network.

use std::io::{self, Read, Write};

use crate::switcher::previews::{MOST, Small};

/// A picture that the app kept, with what tells whether its window is the same.
#[derive(Debug, PartialEq)]
pub struct Kept {
    pub window: isize,
    pub owner: (u32, u32),
    pub picture: Small,
}

/// From the app to View 2.
#[derive(Debug, PartialEq)]
pub enum Ask {
    /// Show the switcher for this gesture.
    Open {
        gesture: u32,
        kept: Vec<Kept>,
    },
    Step(i32),
    Pick,
    Cancel,
}

/// From View 2 to the app.
#[derive(Debug, PartialEq)]
pub enum Say {
    /// The first picture of this gesture is on the screen.
    Shown(u32),
    /// The graphics card could not show this gesture.
    Failed(u32),
    /// The switcher of this gesture left the screen.
    Closed(u32),
    /// The finger lifted on a card. The app is to bring its window forward,
    /// unless it is the one in front.
    Picked { gesture: u32, window: Option<isize> },
    /// A newer picture of a window, with who owned it when it was taken.
    Keep(Kept),
    /// The window blocks capture now.
    Forget(isize),
}

impl Ask {
    pub fn bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::new();
        match self {
            Self::Open { gesture, kept } => {
                bytes.push(1);
                number(&mut bytes, *gesture);
                number(&mut bytes, kept.len() as u32);
                for kept in kept {
                    write_kept(&mut bytes, kept);
                }
            }
            Self::Step(cards) => {
                bytes.push(2);
                number(&mut bytes, *cards as u32);
            }
            Self::Pick => bytes.push(3),
            Self::Cancel => bytes.push(4),
        }
        bytes
    }

    /// The next message, or `None` when the other side closed the pipe.
    pub fn read(from: &mut impl Read) -> io::Result<Option<Self>> {
        let Some(kind) = read_kind(from)? else {
            return Ok(None);
        };
        Ok(Some(match kind {
            1 => {
                let gesture = read_number(from)?;
                let kept = (0..read_number(from)?)
                    .map(|_| read_kept(from))
                    .collect::<io::Result<_>>()?;
                Self::Open { gesture, kept }
            }
            2 => Self::Step(read_number(from)? as i32),
            3 => Self::Pick,
            4 => Self::Cancel,
            _ => return Err(io::ErrorKind::InvalidData.into()),
        }))
    }
}

impl Say {
    pub fn write(&self, to: &mut impl Write) -> io::Result<()> {
        let mut bytes = Vec::new();
        match self {
            Self::Shown(gesture) => {
                bytes.push(1);
                number(&mut bytes, *gesture);
            }
            Self::Failed(gesture) => {
                bytes.push(2);
                number(&mut bytes, *gesture);
            }
            Self::Closed(gesture) => {
                bytes.push(3);
                number(&mut bytes, *gesture);
            }
            Self::Keep(kept) => {
                bytes.push(4);
                write_kept(&mut bytes, kept);
            }
            Self::Forget(window) => {
                bytes.push(5);
                handle(&mut bytes, *window);
            }
            Self::Picked { gesture, window } => {
                bytes.push(6);
                number(&mut bytes, *gesture);
                // No window has the handle 0.
                handle(&mut bytes, window.unwrap_or(0));
            }
        }
        to.write_all(&bytes)?;
        to.flush()
    }

    pub fn read(from: &mut impl Read) -> io::Result<Option<Self>> {
        let Some(kind) = read_kind(from)? else {
            return Ok(None);
        };
        Ok(Some(match kind {
            1 => Self::Shown(read_number(from)?),
            2 => Self::Failed(read_number(from)?),
            3 => Self::Closed(read_number(from)?),
            4 => Self::Keep(read_kept(from)?),
            5 => Self::Forget(read_handle(from)?),
            6 => Self::Picked {
                gesture: read_number(from)?,
                window: Some(read_handle(from)?).filter(|&window| window != 0),
            },
            _ => return Err(io::ErrorKind::InvalidData.into()),
        }))
    }
}

fn number(bytes: &mut Vec<u8>, value: u32) {
    bytes.extend(value.to_le_bytes());
}

fn handle(bytes: &mut Vec<u8>, window: isize) {
    bytes.extend((window as i64).to_le_bytes());
}

fn write_kept(bytes: &mut Vec<u8>, kept: &Kept) {
    handle(bytes, kept.window);
    number(bytes, kept.owner.0);
    number(bytes, kept.owner.1);
    number(bytes, kept.picture.width);
    number(bytes, kept.picture.height);
    bytes.extend(&kept.picture.bgr);
}

fn read_kind(from: &mut impl Read) -> io::Result<Option<u8>> {
    let mut kind = [0];
    loop {
        match from.read(&mut kind) {
            Ok(0) => return Ok(None),
            Ok(_) => return Ok(Some(kind[0])),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

fn read_array<const N: usize>(from: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    from.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn read_number(from: &mut impl Read) -> io::Result<u32> {
    read_array(from).map(u32::from_le_bytes)
}

fn read_handle(from: &mut impl Read) -> io::Result<isize> {
    read_array(from).map(|bytes| i64::from_le_bytes(bytes) as isize)
}

fn read_kept(from: &mut impl Read) -> io::Result<Kept> {
    Ok(Kept {
        window: read_handle(from)?,
        owner: (read_number(from)?, read_number(from)?),
        picture: read_picture(from)?,
    })
}

fn read_picture(from: &mut impl Read) -> io::Result<Small> {
    let (width, height) = (read_number(from)?, read_number(from)?);
    if width > MOST.0 || height > MOST.1 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bgr = vec![0; width as usize * height as usize * 3];
    from.read_exact(&mut bgr)?;
    Ok(Small { width, height, bgr })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn small() -> Small {
        Small {
            width: 2,
            height: 1,
            bgr: vec![1, 2, 3, 4, 5, 6],
        }
    }

    #[test]
    fn every_message_arrives_as_it_was_sent() {
        let asks = [
            Ask::Open {
                gesture: 7,
                kept: vec![Kept {
                    window: -5,
                    owner: (12, 34),
                    picture: small(),
                }],
            },
            Ask::Step(-3),
            Ask::Pick,
            Ask::Cancel,
        ];
        let bytes: Vec<u8> = asks.iter().flat_map(Ask::bytes).collect();
        let mut from = bytes.as_slice();
        for ask in asks {
            assert_eq!(Ask::read(&mut from).unwrap(), Some(ask));
        }
        assert_eq!(Ask::read(&mut from).unwrap(), None);

        let says = [
            Say::Shown(1),
            Say::Failed(2),
            Say::Closed(3),
            Say::Keep(Kept {
                window: 9,
                owner: (56, 78),
                picture: small(),
            }),
            Say::Forget(9),
            Say::Picked {
                gesture: 4,
                window: Some(-5),
            },
            Say::Picked {
                gesture: 5,
                window: None,
            },
        ];
        let mut bytes = Vec::new();
        for say in &says {
            say.write(&mut bytes).unwrap();
        }
        let mut from = bytes.as_slice();
        for say in says {
            assert_eq!(Say::read(&mut from).unwrap(), Some(say));
        }
        assert_eq!(Say::read(&mut from).unwrap(), None);
    }

    #[test]
    fn a_cut_or_wrong_message_is_an_error() {
        let whole = Ask::Step(1).bytes();
        assert!(Ask::read(&mut &whole[..3]).is_err());
        assert!(Ask::read(&mut [9].as_slice()).is_err());
        // A picture larger than any that is kept is not read into memory.
        let mut large = vec![4];
        handle(&mut large, 1);
        number(&mut large, 2);
        number(&mut large, 3);
        number(&mut large, u32::MAX);
        number(&mut large, u32::MAX);
        assert!(Say::read(&mut large.as_slice()).is_err());
    }
}
