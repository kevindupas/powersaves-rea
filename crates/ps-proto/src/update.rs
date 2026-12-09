//! Mise à jour du firmware par `99 N` (doc firmware, sections 4 et 7.3).
//!
//! Même protocole que Datel côté hôte : `99 N`, puis N Ko d'image en paquets de 64 octets, dans
//! l'ordre. Différence : la page 0 (table des vecteurs) est gardée en RAM et écrite à la fin, et
//! son premier mot (pointeur de pile initial) en tout dernier. Tant qu'il vaut `FFFFFFFF`,
//! l'« empty check » du STM32F04x fait démarrer le chargeur ST au prochain chargement des option
//! bytes (RM0091 §2.5) : une mise à jour coupée n'importe où reste récupérable par DFU USB.
//!
//! Ce module ne décide que l'ordre et les vérifications. Le firmware l'exécute depuis la RAM
//! (la flash est effacée pendant l'opération).

/// Début de la flash.
pub const FLASH_BASE: u32 = 0x0800_0000;
/// Taille de la flash du STM32F042x6.
pub const FLASH_SIZE: u32 = 32 * 1024;
/// Taille d'une page (STM32F042 : 1 Ko).
pub const PAGE: usize = 1024;
/// Taille d'un paquet USB de l'image.
pub const PACKET: usize = 64;
/// RAM du STM32F042x6 : 6 Ko.
pub const RAM_BASE: u32 = 0x2000_0000;
pub const RAM_END: u32 = RAM_BASE + 6 * 1024;
/// Taille de la table des vecteurs vérifiée (pile, reset, NMI, HardFault).
const VECTORS_CHECKED: usize = 4;

/// Accès à la flash, fourni par le firmware.
///
/// Sémantique attendue (STM32F0, RM0091 §3) : l'effacement met tout à `FF` ; la programmation
/// d'un mot dont la valeur actuelle n'est pas `FFFFFFFF` est une erreur.
pub trait Flash {
    /// Efface toute la flash (MER). Inclut le déverrouillage.
    fn erase_all(&mut self) -> Result<(), Error>;
    /// Programme un mot de 32 bits (deux demi-mots), adresse alignée sur 4.
    fn program(&mut self, addr: u32, word: u32) -> Result<(), Error>;
    /// Lit un mot.
    fn read(&mut self, addr: u32) -> u32;
    /// Reverrouille la flash.
    fn lock(&mut self);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// N hors de 1..=32.
    BadSize,
    /// La flash n'est pas vide après l'effacement.
    NotBlank { addr: u32 },
    /// Erreur signalée par le contrôleur flash (PGERR, WRPRTERR, délai).
    Hw,
    /// Relecture différente de ce qui a été écrit.
    Verify { addr: u32 },
    /// Paquet reçu alors que l'image est complète.
    Overflow,
    /// Image incomplète au moment de finir.
    Incomplete,
    /// Table des vecteurs invalide : on n'écrit pas la page 0 (la puce redémarrera sur le chargeur ST).
    BadVectors,
}

/// Où en est la réception.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    More,
    /// Tous les paquets sont reçus : appeler [`Updater::finish`].
    Complete,
}

pub struct Updater {
    kb: u8,
    received: usize,
    page0: [u8; PAGE],
    /// CRC32 des pages 1 à N-1, au fil de l'écriture.
    crc: Crc32,
}

impl Updater {
    /// Taille de l'image en octets.
    pub fn image_len(&self) -> usize {
        self.kb as usize * PAGE
    }

    pub fn received(&self) -> usize {
        self.received
    }

    /// Efface toute la flash et vérifie qu'elle est vide sur les N premiers Ko (au minimum le
    /// premier mot : après ça, une coupure mène au chargeur ST).
    pub fn begin(kb: u8, flash: &mut impl Flash) -> Result<Self, Error> {
        if !(1..=(FLASH_SIZE as usize / PAGE) as u8).contains(&kb) {
            return Err(Error::BadSize);
        }
        flash.erase_all()?;
        let end = FLASH_BASE + kb as u32 * PAGE as u32;
        for addr in (FLASH_BASE..end).step_by(4) {
            if flash.read(addr) != 0xFFFF_FFFF {
                return Err(Error::NotBlank { addr });
            }
        }
        Ok(Self { kb, received: 0, page0: [0xFF; PAGE], crc: Crc32::new() })
    }

    /// Reçoit le paquet suivant (64 octets). Les paquets de la page 0 restent en RAM ; les autres
    /// sont programmés et relus tout de suite.
    pub fn feed(&mut self, packet: &[u8; PACKET], flash: &mut impl Flash) -> Result<Progress, Error> {
        if self.received >= self.image_len() {
            return Err(Error::Overflow);
        }
        let off = self.received;
        if off < PAGE {
            self.page0[off..off + PACKET].copy_from_slice(packet);
        } else {
            let (words, _) = packet.as_chunks::<4>();
            for (i, w) in words.iter().enumerate() {
                let addr = FLASH_BASE + (off + i * 4) as u32;
                let word = u32::from_le_bytes(*w);
                write_word(flash, addr, word)?;
                self.crc.word(word);
            }
        }
        self.received += PACKET;
        Ok(if self.received == self.image_len() { Progress::Complete } else { Progress::More })
    }

    /// Relit les pages 1 à N-1, vérifie la table des vecteurs, puis écrit la page 0 : mots 1 à
    /// 255, et le mot 0 en tout dernier. Reverrouille la flash dans tous les cas.
    pub fn finish(&self, flash: &mut impl Flash) -> Result<(), Error> {
        let r = self.finish_inner(flash);
        flash.lock();
        r
    }

    fn finish_inner(&self, flash: &mut impl Flash) -> Result<(), Error> {
        if self.received != self.image_len() {
            return Err(Error::Incomplete);
        }
        // Le reste de l'image est-il toujours là, intact ?
        let end = FLASH_BASE + self.image_len() as u32;
        let mut crc = Crc32::new();
        for addr in (FLASH_BASE + PAGE as u32..end).step_by(4) {
            crc.word(flash.read(addr));
        }
        if crc.value() != self.crc.value() {
            return Err(Error::Verify { addr: FLASH_BASE + PAGE as u32 });
        }
        check_vectors(&self.page0, end)?;
        let word = |i: usize| u32::from_le_bytes(self.page0[i * 4..i * 4 + 4].try_into().unwrap());
        for i in 1..PAGE / 4 {
            write_word(flash, FLASH_BASE + i as u32 * 4, word(i))?;
        }
        write_word(flash, FLASH_BASE, word(0))
    }
}

/// CRC32 (IEEE, réfléchi), bit à bit : peu de code, assez rapide pour 31 Ko.
#[derive(Clone, Copy)]
struct Crc32(u32);

impl Crc32 {
    const fn new() -> Self {
        Self(0xFFFF_FFFF)
    }
    fn word(&mut self, w: u32) {
        for b in w.to_le_bytes() {
            self.0 ^= b as u32;
            for _ in 0..8 {
                self.0 = if self.0 & 1 != 0 { (self.0 >> 1) ^ 0xEDB8_8320 } else { self.0 >> 1 };
            }
        }
    }
    fn value(&self) -> u32 {
        !self.0
    }
}

/// Programme un mot (sauf s'il vaut `FFFFFFFF`, déjà en place après l'effacement) et le relit.
fn write_word(flash: &mut impl Flash, addr: u32, word: u32) -> Result<(), Error> {
    if word != 0xFFFF_FFFF {
        flash.program(addr, word)?;
    }
    if flash.read(addr) != word {
        return Err(Error::Verify { addr });
    }
    Ok(())
}

/// Pile initiale dans la RAM et alignée ; vecteurs reset, NMI et HardFault en Thumb, dans l'image.
pub fn check_vectors(page0: &[u8], image_end: u32) -> Result<(), Error> {
    let w = |i: usize| u32::from_le_bytes(page0[i * 4..i * 4 + 4].try_into().unwrap());
    let sp = w(0);
    if !(RAM_BASE < sp && sp <= RAM_END && sp % 4 == 0) {
        return Err(Error::BadVectors);
    }
    for i in 1..VECTORS_CHECKED {
        let v = w(i);
        let code = v & !1;
        if v & 1 != 1 || code < FLASH_BASE + 4 * VECTORS_CHECKED as u32 || code >= image_end {
            return Err(Error::BadVectors);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
