//! The palms behind our settings: those the game has behind its questions, read from the player's own files. Nothing of them is ours to give away.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use larp_formats::bc7;
use larp_formats::texture::{Dimension, Swizzle, Texture, TextureDesc};
use larp_overlay::settings::Art;

/// Where it lies in the build of the game that this engine is for: the file, its first byte and its bytes, packed.
const FILE: &str = "data/ttdb/ui/ttdb_ui.ttpf";
const AT: u64 = 0x2124_6200;
const PACKED: usize = 145_085;
/// What it is: a texture of blocks (BC7) of one level, laid out as the console does.
const SIZE: [usize; 2] = [2048, 1024];
const BC7: u32 = 98;

/// Puts the palms behind the settings.
pub(super) fn show(game: &Path) {
    match palms(game) {
        Ok(art) => art.show(),
        Err(why) => tracing::warn!("panels: the settings are without the game's palms: {why}"),
    }
}

fn palms(game: &Path) -> Result<Art, String> {
    let mut packed = vec![0; PACKED];
    let mut file = std::fs::File::open(game.join(FILE)).map_err(|e| e.to_string())?;
    file.seek(SeekFrom::Start(AT)).and_then(|_| file.read_exact(&mut packed)).map_err(|e| e.to_string())?;
    let mut tiled = vec![0; SIZE[0] * SIZE[1]];
    // (It ends with a sum of what was packed: other bytes than these do not get through.)
    let bytes = larp_deflate::Decompressor::new().ok_or("no memory to unpack them")?.zlib(&packed, &mut tiled).map_err(|e| format!("{e:?}"))?;
    if bytes != tiled.len() {
        return Err(format!("{bytes} bytes of {}", tiled.len()));
    }
    covers(&tiled)
}

/// How much each point covers: the colour is the same everywhere.
fn covers(tiled: &[u8]) -> Result<Art, String> {
    let [width, height] = SIZE;
    let desc = TextureDesc {
        dimension: Dimension::Tex2d,
        width: width as u32,
        height: height as u32,
        depth_or_array: 1,
        mips: 1,
        format: BC7,
        samples: 1,
        swizzle: Swizzle::SW_64KB_D,
    };
    let texture = Texture::new(&desc).map_err(|e| format!("{e:?}"))?;
    // A row of blocks has four of points, a block 16 bytes.
    let pitch = width * 4;
    let mut blocks = vec![0; tiled.len()];
    texture.planes[0].layout.detile(tiled, 0, 0, &mut blocks, pitch, tiled.len()).map_err(|e| format!("{e:?}"))?;
    let mut covers = vec![0; width * height];
    for (i, block) in blocks.as_chunks().0.iter().enumerate() {
        let (x, y) = (i * 4 % width, i * 4 / width * 4);
        for (row, alpha) in bc7::alpha(block).chunks_exact(4).enumerate() {
            let at = (y + row) * width + x;
            covers[at..at + 4].copy_from_slice(alpha);
        }
    }
    Ok(Art { width, covers })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_go_where_the_console_has_them() {
        let mut tiled = vec![0; SIZE[0] * SIZE[1]];
        assert!(covers(&tiled).unwrap().covers.iter().all(|&a| a == 0));
        // Its first 64 KB are 256 points across and down: the second block is beside the first, the next 64 KB begin beside them.
        tiled[16..32].fill(1);
        tiled[64 << 10..(64 << 10) + 16].fill(1);
        let art = covers(&tiled).unwrap();
        let full: Vec<usize> = (0..art.covers.len()).filter(|&i| art.covers[i] == 255).collect();
        assert_eq!(full.len(), 32);
        assert_eq!((full[0], full[4]), (4, 256));
    }

    #[test]
    fn without_the_file_there_are_none() {
        assert!(palms(Path::new("nowhere")).is_err());
    }
}
