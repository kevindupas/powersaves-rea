//! Mise à jour du firmware par `99 N` (doc firmware, sections 4 et 7.3).
//!
//! Même protocole que Datel côté hôte : `99 N`, puis N Ko d'image en paquets de 64 octets, dans
//! l'ordre. Différence : le premier mot de l'image (pointeur de pile initial, à 0x08000000) est
//! gardé en RAM et programmé en tout dernier, après relecture de tout le reste. Tant qu'il vaut
//! `FFFFFFFF`, l'« empty check » du STM32F04x fait démarrer le chargeur ST au prochain chargement
//! des option bytes (RM0091 §2.5) : une mise à jour coupée reste récupérable par DFU USB.
//!
//! Risques résiduels, impossibles à supprimer sur STM32F0 :
//! - le mot 0 se programme en deux demi-mots : une coupure entre les deux (fenêtre d'environ
//!   50 µs) laisse un mot ni vide ni valide ;
//! - un effacement global (MER) coupé laisse un contenu indéterminé.
//!
//! Obligations du firmware qui utilise ce module :
//! - exécuter tout le chemin de mise à jour depuis la RAM : construire l'[`Updater`] avant
//!   [`Updater::erase`], ne rien appeler en flash ensuite (ni `memcpy`, ni panique) ;
//! - après une erreur comme après un succès, redémarrer par `OBL_LAUNCH` (rechargement des option
//!   bytes, donc de l'empty check), jamais par un simple reset NVIC ;
//! - abandonner (même sortie) si aucun paquet n'arrive pendant quelques secondes ;
//! - refuser un paquet de moins de 64 octets (erreur, même sortie).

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
const VECTORS_CHECKED: u32 = 4;
/// Tentatives d'effacement avant abandon.
pub const ERASE_TRIES: u8 = 4;
const BLANK: u32 = 0xFFFF_FFFF;

/// Accès à la flash, fourni par le firmware (fonctions exécutées depuis la RAM).
///
/// Sémantique attendue (STM32F0, RM0091 §3) : l'effacement met tout à `FF` ; on programme par
/// demi-mots, et programmer un demi-mot non vide est une erreur (PGERR).
pub trait Flash {
    /// Déverrouille la flash (clés KEYR).
    fn unlock(&mut self);
    /// Efface toute la flash (MER).
    fn erase_all(&mut self) -> Result<(), Error>;
    /// Efface une page de 1 Ko.
    fn erase_page(&mut self, addr: u32) -> Result<(), Error>;
    /// Programme un demi-mot (PG), adresse alignée sur 2.
    fn program_half(&mut self, addr: u32, half: u16) -> Result<(), Error>;
    /// Lit un mot.
    fn read(&mut self, addr: u32) -> u32;
    /// Reverrouille la flash.
    fn lock(&mut self);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// N hors de 1..=32.
    BadSize,
    /// La flash n'est pas vide après [`ERASE_TRIES`] effacements.
    NotBlank { addr: u32 },
    /// Erreur signalée par le contrôleur flash (PGERR, WRPRTERR, délai).
    Hw,
    /// Relecture différente de ce qui a été écrit.
    Verify { addr: u32 },
    /// Paquet reçu alors que l'image est complète.
    Overflow,
    /// Image incomplète au moment de finir.
    Incomplete,
    /// Table des vecteurs invalide : le mot 0 n'est pas écrit (la puce redémarrera sur le chargeur ST).
    BadVectors,
    /// Appel hors séquence (avant l'effacement, après une erreur ou après la fin).
    State,
}

/// Où en est la réception.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    More,
    /// Tous les paquets sont reçus : appeler [`Updater::finish`].
    Complete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    New,
    Receiving,
    Done,
    Failed,
}

/// Mise à jour en cours. Petite (une vingtaine d'octets) : rien à copier, à placer en RAM avant
/// l'effacement.
pub struct Updater {
    kb: u8,
    phase: Phase,
    received: u32,
    /// Premier mot de l'image, écrit en dernier.
    word0: u32,
    /// CRC32 des mots 1 à fin, au fil de l'écriture.
    crc: Crc32,
}

impl Updater {
    /// Prépare une mise à jour de `kb` Ko, sans toucher à la flash.
    pub const fn new(kb: u8) -> Result<Self, Error> {
        if kb == 0 || kb as u32 > FLASH_SIZE / PAGE as u32 {
            return Err(Error::BadSize);
        }
        Ok(Self { kb, phase: Phase::New, received: 0, word0: BLANK, crc: Crc32::new() })
    }

    /// Taille de l'image en octets.
    #[inline(always)]
    pub fn image_len(&self) -> u32 {
        self.kb as u32 * PAGE as u32
    }

    #[inline(always)]
    pub fn received(&self) -> u32 {
        self.received
    }

    /// Vrai une fois l'image entière écrite et vérifiée.
    #[inline(always)]
    pub fn done(&self) -> bool {
        self.phase == Phase::Done
    }

    /// Efface toute la flash et vérifie qu'elle est vide, mot 0 en premier. En cas d'échec,
    /// recommence (page 0 puis effacement global) jusqu'à [`ERASE_TRIES`] fois.
    #[inline(always)]
    pub fn erase(&mut self, flash: &mut impl Flash) -> Result<(), Error> {
        if self.phase != Phase::New {
            return Err(self.fail(flash, Error::State));
        }
        flash.unlock();
        let mut last = Error::Hw;
        for attempt in 0..ERASE_TRIES {
            if attempt > 0 {
                // Le mot 0 d'abord : c'est lui qui décide du filet.
                if let Err(e) = flash.erase_page(FLASH_BASE) {
                    last = e;
                    continue;
                }
            }
            if let Err(e) = flash.erase_all() {
                last = e;
                continue;
            }
            match self.first_not_blank(flash) {
                None => {
                    self.phase = Phase::Receiving;
                    return Ok(());
                }
                Some(addr) => last = Error::NotBlank { addr },
            }
        }
        Err(self.fail(flash, last))
    }

    #[inline(always)]
    fn first_not_blank(&self, flash: &mut impl Flash) -> Option<u32> {
        let mut addr = FLASH_BASE;
        while addr < FLASH_BASE + self.image_len() {
            if flash.read(addr) != BLANK {
                return Some(addr);
            }
            addr += 4;
        }
        None
    }

    /// Reçoit le paquet suivant (64 octets) : programmé et relu tout de suite, sauf le mot 0.
    #[inline(always)]
    pub fn feed(&mut self, packet: &[u8; PACKET], flash: &mut impl Flash) -> Result<Progress, Error> {
        if self.phase != Phase::Receiving {
            return Err(self.fail(flash, Error::State));
        }
        if self.received >= self.image_len() {
            return Err(self.fail(flash, Error::Overflow));
        }
        let (words, _) = packet.as_chunks::<4>();
        let mut addr = FLASH_BASE + self.received;
        for w in words {
            let word = u32::from_le_bytes(*w);
            if addr == FLASH_BASE {
                self.word0 = word;
            } else {
                if let Err(e) = write_word(flash, addr, word) {
                    return Err(self.fail(flash, e));
                }
                self.crc.word(word);
            }
            addr += 4;
        }
        self.received += PACKET as u32;
        Ok(if self.received == self.image_len() { Progress::Complete } else { Progress::More })
    }

    /// Relit toute l'image (CRC), vérifie la table des vecteurs, puis programme le mot 0.
    /// Reverrouille la flash dans tous les cas.
    #[inline(always)]
    pub fn finish(&mut self, flash: &mut impl Flash) -> Result<(), Error> {
        if self.phase != Phase::Receiving {
            return Err(self.fail(flash, Error::State));
        }
        if self.received != self.image_len() {
            return Err(self.fail(flash, Error::Incomplete));
        }
        let end = FLASH_BASE + self.image_len();
        let mut crc = Crc32::new();
        let mut addr = FLASH_BASE + 4;
        while addr < end {
            crc.word(flash.read(addr));
            addr += 4;
        }
        if crc.value() != self.crc.value() {
            return Err(self.fail(flash, Error::Verify { addr: FLASH_BASE + 4 }));
        }
        let vectors = [
            self.word0,
            flash.read(FLASH_BASE + 4),
            flash.read(FLASH_BASE + 8),
            flash.read(FLASH_BASE + 12),
        ];
        if let Err(e) = check_vectors(&vectors, end) {
            return Err(self.fail(flash, e));
        }
        if let Err(e) = write_word(flash, FLASH_BASE, self.word0) {
            return Err(self.fail(flash, e));
        }
        flash.lock();
        self.phase = Phase::Done;
        Ok(())
    }

    /// Abandon explicite (paquet court, délai dépassé…) : reverrouille, refuse toute suite.
    #[inline(always)]
    pub fn abort(&mut self, flash: &mut impl Flash) {
        if self.phase != Phase::Done {
            self.fail(flash, Error::State);
        }
    }

    #[inline(always)]
    fn fail(&mut self, flash: &mut impl Flash, e: Error) -> Error {
        flash.lock();
        self.phase = Phase::Failed;
        e
    }
}

/// CRC32 (IEEE, réfléchi), bit à bit : peu de code, assez rapide pour 32 Ko.
#[derive(Clone, Copy)]
struct Crc32(u32);

impl Crc32 {
    const fn new() -> Self {
        Self(BLANK)
    }
    #[inline(always)]
    fn word(&mut self, w: u32) {
        let mut c = self.0 ^ w;
        // 32 bits d'un coup : équivaut aux 4 octets en little-endian.
        let mut i = 0;
        while i < 32 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
            i += 1;
        }
        self.0 = c;
    }
    fn value(&self) -> u32 {
        !self.0
    }
}

/// Programme un mot (demi-mot bas puis haut, en sautant les demi-mots `FFFF` déjà en place après
/// l'effacement) et le relit.
#[inline(always)]
fn write_word(flash: &mut impl Flash, addr: u32, word: u32) -> Result<(), Error> {
    let (lo, hi) = (word as u16, (word >> 16) as u16);
    if lo != 0xFFFF {
        flash.program_half(addr, lo)?;
    }
    if hi != 0xFFFF {
        flash.program_half(addr + 2, hi)?;
    }
    if flash.read(addr) != word {
        return Err(Error::Verify { addr });
    }
    Ok(())
}

/// `v` = mots 0 à 3 de l'image. Pile initiale dans la RAM et alignée ; vecteurs reset, NMI et
/// HardFault en Thumb, après la table vérifiée et avant la fin de l'image.
#[inline(always)]
pub fn check_vectors(v: &[u32; VECTORS_CHECKED as usize], image_end: u32) -> Result<(), Error> {
    let sp = v[0];
    if !(RAM_BASE < sp && sp <= RAM_END && sp.is_multiple_of(4)) {
        return Err(Error::BadVectors);
    }
    for &x in &v[1..] {
        let code = x & !1;
        if x & 1 != 1 || code < FLASH_BASE + 4 * VECTORS_CHECKED || code >= image_end {
            return Err(Error::BadVectors);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
