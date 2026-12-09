use super::*;

const WORDS: usize = FLASH_SIZE as usize / 4;

/// Double de la flash du STM32F042 : programmation par demi-mots, refusée sur un demi-mot non
/// vide (PGERR), coupure de courant simulée après un nombre d'opérations donné.
struct MockFlash {
    w: Vec<u32>,
    /// Opérations (effacement, programmation) encore possibles avant la « coupure ».
    budget: usize,
    /// Adresses de demi-mots programmés, dans l'ordre.
    log: Vec<u32>,
    locked: bool,
    /// Effacement global incomplet simulé : ce mot garde sa valeur.
    stuck: Option<usize>,
    /// Le mot `stuck` résiste aussi à ce nombre d'effacements de page.
    stuck_pages: usize,
    /// Bit retourné à la programmation de cette adresse.
    flip_at: Option<u32>,
}

impl MockFlash {
    fn new() -> Self {
        Self {
            w: vec![0x1234_5678; WORDS], // ancien firmware
            budget: usize::MAX,
            log: vec![],
            locked: true,
            stuck: None,
            stuck_pages: usize::MAX,
            flip_at: None,
        }
    }
    fn idx(addr: u32) -> usize {
        assert_eq!(addr % 2, 0);
        assert!((FLASH_BASE..FLASH_BASE + FLASH_SIZE).contains(&addr), "{addr:#X}");
        ((addr - FLASH_BASE) / 4) as usize
    }
    fn spend(&mut self) -> Result<(), Error> {
        if self.budget == 0 {
            return Err(Error::Hw);
        }
        self.budget -= 1;
        Ok(())
    }
    fn word0_blank(&self) -> bool {
        self.w[0] == 0xFFFF_FFFF
    }
}

impl Flash for MockFlash {
    fn unlock(&mut self) {
        self.locked = false;
    }
    fn erase_all(&mut self) -> Result<(), Error> {
        assert!(!self.locked, "effacement flash verrouillée");
        self.spend()?;
        for (i, w) in self.w.iter_mut().enumerate() {
            if Some(i) != self.stuck {
                *w = 0xFFFF_FFFF;
            }
        }
        Ok(())
    }
    fn erase_page(&mut self, addr: u32) -> Result<(), Error> {
        assert!(!self.locked, "effacement flash verrouillée");
        assert_eq!((addr - FLASH_BASE) % PAGE as u32, 0);
        self.spend()?;
        let first = Self::idx(addr);
        for i in first..first + PAGE / 4 {
            if Some(i) == self.stuck && self.stuck_pages > 0 {
                continue;
            }
            self.w[i] = 0xFFFF_FFFF;
        }
        if self.stuck.is_some_and(|i| (first..first + PAGE / 4).contains(&i)) {
            if self.stuck_pages == 0 {
                self.stuck = None;
            } else {
                self.stuck_pages -= 1;
            }
        }
        Ok(())
    }
    fn program_half(&mut self, addr: u32, half: u16) -> Result<(), Error> {
        assert!(!self.locked, "programmation flash verrouillée");
        self.spend()?;
        let i = Self::idx(addr);
        let shift = if addr % 4 == 2 { 16 } else { 0 };
        if (self.w[i] >> shift) as u16 != 0xFFFF {
            return Err(Error::Hw); // PGERR
        }
        let half = if self.flip_at == Some(addr) { half ^ 1 } else { half };
        self.w[i] = (self.w[i] & !(0xFFFF << shift)) | ((half as u32) << shift);
        self.log.push(addr);
        Ok(())
    }
    fn read(&mut self, addr: u32) -> u32 {
        assert_eq!(addr % 4, 0);
        self.w[Self::idx(addr)]
    }
    fn lock(&mut self) {
        self.locked = true;
    }
}

/// Image valide de `kb` Ko : vecteurs plausibles, contenu pseudo-aléatoire, quelques mots FF.
fn image(kb: u8) -> Vec<u8> {
    let len = kb as usize * PAGE;
    let mut img: Vec<u8> = (0..len).map(|i| (i as u32).wrapping_mul(2_654_435_761).to_le_bytes()[3]).collect();
    let mut put = |i: usize, v: u32| {
        if i * 4 < len {
            img[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes())
        }
    };
    put(0, 0x2000_1800); // pile en haut de la RAM
    put(1, 0x0800_00C1); // reset
    put(2, 0x0800_00C3); // NMI
    put(3, 0x0800_00C5); // HardFault
    put(100, 0xFFFF_FFFF); // dans la page 0
    put(300, 0xFFFF_FFFF); // page 1, si elle existe
    img
}

fn packets(img: &[u8]) -> impl Iterator<Item = [u8; PACKET]> + '_ {
    img.as_chunks::<PACKET>().0.iter().copied()
}

/// Prépare et efface.
fn begin(kb: u8, flash: &mut MockFlash) -> Result<Updater, Error> {
    let mut u = Updater::new(kb)?;
    u.erase(flash)?;
    Ok(u)
}

/// Déroule une mise à jour complète.
fn run(img: &[u8], flash: &mut MockFlash) -> Result<(), Error> {
    let mut u = begin((img.len() / PAGE) as u8, flash)?;
    let mut last = Progress::More;
    for p in packets(img) {
        last = u.feed(&p, flash)?;
    }
    assert_eq!(last, Progress::Complete);
    u.finish(flash)
}

fn flash_matches(flash: &MockFlash, img: &[u8]) -> bool {
    img.as_chunks::<4>()
        .0
        .iter()
        .enumerate()
        .all(|(i, w)| flash.w[i] == u32::from_le_bytes(*w))
        && flash.w[img.len() / 4..].iter().all(|&w| w == 0xFFFF_FFFF)
}

#[test]
fn taille_bornee() {
    let mut f = MockFlash::new();
    assert_eq!(begin(0, &mut f).err(), Some(Error::BadSize));
    assert_eq!(begin(33, &mut f).err(), Some(Error::BadSize));
    assert_eq!(f.w[0], 0x1234_5678, "rien d'effacé pour une taille refusée");
    assert!(f.locked);
    assert!(begin(32, &mut f).is_ok());
}

#[test]
fn mise_a_jour_complete() {
    for kb in [1, 11, 32] {
        let img = image(kb);
        let mut f = MockFlash::new();
        run(&img, &mut f).unwrap();
        assert!(flash_matches(&f, &img), "{kb} Ko");
        assert!(f.locked);
    }
}

#[test]
fn premier_mot_ecrit_en_dernier() {
    let img = image(11);
    let mut f = MockFlash::new();
    run(&img, &mut f).unwrap();
    let n = f.log.len();
    // Les deux demi-mots du mot 0, et rien d'autre à cette adresse avant.
    assert_eq!(&f.log[n - 2..], &[FLASH_BASE, FLASH_BASE + 2]);
    assert!(!f.log[..n - 2].iter().any(|&a| a < FLASH_BASE + 4));
}

#[test]
fn mot_0_vide_tant_que_finish_n_est_pas_appele() {
    let img = image(11);
    let mut f = MockFlash::new();
    let mut u = begin(11, &mut f).unwrap();
    for p in packets(&img) {
        u.feed(&p, &mut f).unwrap();
    }
    assert!(f.word0_blank());
    assert!(!u.done());
}

#[test]
fn coupure_de_courant_a_chaque_operation() {
    // Pour chaque instant de coupure possible : soit la mise à jour est finie et l'image est
    // exacte, soit le premier mot est vide (=> chargeur ST au prochain démarrage), soit — seul
    // risque résiduel, documenté — la coupure tombe entre les deux demi-mots du mot 0.
    let img = image(3);
    let mut total = MockFlash::new();
    run(&img, &mut total).unwrap();
    let ops = 1 + total.log.len(); // effacement + demi-mots
    let mut residual = 0;
    for budget in 0..=ops {
        let mut f = MockFlash::new();
        f.budget = budget;
        match run(&img, &mut f) {
            Ok(()) => {
                assert_eq!(budget, ops);
                assert!(flash_matches(&f, &img));
            }
            Err(_) => {
                assert!(budget < ops);
                assert!(f.locked, "flash reverrouillée après l'erreur");
                if budget == 0 {
                    assert_eq!(f.w[0], 0x1234_5678, "rien d'effacé");
                } else if !f.word0_blank() {
                    residual += 1;
                    assert_eq!(budget, ops - 1, "seule la coupure entre les demi-mots du mot 0");
                    assert_eq!(f.w[0] >> 16, 0xFFFF, "demi-mot haut pas encore écrit");
                }
            }
        }
    }
    assert_eq!(residual, 1);
}

#[test]
fn transfert_usb_interrompu_a_chaque_paquet() {
    let img = image(11);
    let n = img.len() / PACKET;
    for k in 0..n {
        let mut f = MockFlash::new();
        let mut u = begin(11, &mut f).unwrap();
        for p in packets(&img).take(k) {
            assert_eq!(u.feed(&p, &mut f).unwrap(), Progress::More);
        }
        assert!(f.word0_blank(), "{k} paquets");
        assert_eq!(u.finish(&mut f), Err(Error::Incomplete));
        assert!(f.word0_blank());
        assert!(f.locked);
        // Plus rien n'est accepté ensuite.
        assert_eq!(u.feed(&[0; PACKET], &mut f), Err(Error::State));
    }
}

#[test]
fn vecteurs_invalides_page_0_jamais_ecrite() {
    let cases: [(usize, u32); 8] = [
        (0, 0xFFFF_FFFF), // pile vide (image sans page 0)
        (0, 0x2000_0000), // pile au tout début : rien d'utilisable
        (0, 0x2000_1804), // au-delà des 6 Ko
        (0, 0x2000_17FE), // mal alignée
        (1, 0x0800_00C0), // reset sans le bit Thumb
        (1, 0x0800_2C01), // reset pile à la fin de l'image de 11 Ko (borne exclue)
        (2, 0x0800_000F), // NMI dans la table des vecteurs
        (3, 0x0000_0001), // HardFault hors flash
    ];
    for (i, v) in cases {
        let mut img = image(11);
        img[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        let mut f = MockFlash::new();
        assert_eq!(run(&img, &mut f), Err(Error::BadVectors), "mot {i} = {v:#X}");
        assert!(f.word0_blank());
        assert!(f.locked);
    }
}

#[test]
fn erreur_de_relecture() {
    // Détectée à l'écriture, en page 1 comme en page 0 : mot 0 jamais écrit.
    let img = image(4);
    for addr in [FLASH_BASE + 0x408, FLASH_BASE + 20] {
        let mut f = MockFlash::new();
        f.flip_at = Some(addr);
        assert_eq!(run(&img, &mut f), Err(Error::Verify { addr }));
        assert!(f.word0_blank());
        assert!(f.locked);
    }
    // Sur le mot 0 lui-même : erreur signalée (le firmware redémarre par OBL_LAUNCH ; mot non
    // vide mais faux = cas résiduel du même ordre que la coupure entre demi-mots).
    let mut f = MockFlash::new();
    f.flip_at = Some(FLASH_BASE);
    assert_eq!(run(&img, &mut f), Err(Error::Verify { addr: FLASH_BASE }));
    assert!(f.locked);
}

#[test]
fn flash_alteree_apres_ecriture_detectee_par_le_crc() {
    let img = image(4);
    let mut f = MockFlash::new();
    for i in [3, PAGE / 4 + 7] {
        let mut u = begin(4, &mut f).unwrap();
        for p in packets(&img) {
            u.feed(&p, &mut f).unwrap();
        }
        f.w[i] ^= 0x10; // page 0 comprise
        assert!(matches!(u.finish(&mut f), Err(Error::Verify { .. })));
        assert!(f.word0_blank());
        assert!(f.locked);
        f = MockFlash::new();
    }
}

#[test]
fn effacement_incomplet_detecte() {
    let mut f = MockFlash::new();
    f.stuck = Some(42);
    assert_eq!(begin(11, &mut f).err(), Some(Error::NotBlank { addr: FLASH_BASE + 42 * 4 }));
    assert!(f.locked);
}

#[test]
fn mot_0_tetu_efface_par_les_tentatives_suivantes() {
    // Revue : MER qui laisse le mot 0 => plus de DFU. On réessaie (page 0 puis MER).
    let mut f = MockFlash::new();
    f.stuck = Some(0);
    f.stuck_pages = 1; // résiste au MER et au premier effacement de page
    let img = image(2);
    let mut u = Updater::new(2).unwrap();
    u.erase(&mut f).unwrap();
    assert!(f.word0_blank());
    for p in packets(&img) {
        u.feed(&p, &mut f).unwrap();
    }
    u.finish(&mut f).unwrap();
    assert!(flash_matches(&f, &img));
}

#[test]
fn mot_0_jamais_efface() {
    let mut f = MockFlash::new();
    f.stuck = Some(0);
    assert_eq!(begin(2, &mut f).err(), Some(Error::NotBlank { addr: FLASH_BASE }));
    assert!(f.locked);
}

#[test]
fn paquet_en_trop_refuse() {
    let img = image(1);
    let mut f = MockFlash::new();
    let mut u = begin(1, &mut f).unwrap();
    for p in packets(&img) {
        u.feed(&p, &mut f).unwrap();
    }
    assert_eq!(u.feed(&[0; PACKET], &mut f), Err(Error::Overflow));
    assert!(f.locked);
}

#[test]
fn appels_hors_sequence_refuses() {
    let mut f = MockFlash::new();
    let mut u = Updater::new(1).unwrap();
    assert_eq!(u.feed(&[0; PACKET], &mut f), Err(Error::State), "avant l'effacement");
    assert_eq!(f.w[0], 0x1234_5678);
    let mut u = begin(1, &mut f).unwrap();
    assert_eq!(u.erase(&mut f), Err(Error::State), "deuxième effacement");
    let img = image(1);
    let mut u = begin(1, &mut f).unwrap();
    for p in packets(&img) {
        u.feed(&p, &mut f).unwrap();
    }
    u.finish(&mut f).unwrap();
    assert!(u.done());
    assert_eq!(u.finish(&mut f), Err(Error::State), "deuxième finish");
}

#[test]
fn abandon_explicite() {
    let img = image(2);
    let mut f = MockFlash::new();
    let mut u = begin(2, &mut f).unwrap();
    u.feed(&packets(&img).next().unwrap(), &mut f).unwrap();
    u.abort(&mut f);
    assert!(f.locked);
    assert!(f.word0_blank());
    assert_eq!(u.feed(&[0; PACKET], &mut f), Err(Error::State));
}

#[test]
fn crc32_de_reference() {
    // CRC32 IEEE de « 123456789 » = CBF43926 ; ici sur des mots, donc on vérifie sur 4 octets
    // connus : CRC32(00 00 00 00) = 2144DF1C.
    let mut c = Crc32::new();
    c.word(0);
    assert_eq!(c.value(), 0x2144_DF1C);
    // CRC32(« 1234 ») = 9BE3E0A3 (octets 31 32 33 34, mot little-endian).
    let mut c = Crc32::new();
    c.word(u32::from_le_bytes(*b"1234"));
    assert_eq!(c.value(), 0x9BE3_E0A3);
}

/// Image Datel réextraite localement (hors dépôt) : `PS_DATEL_FW=/chemin/fw.bin cargo test`.
#[test]
fn image_datel_acceptee() {
    let Ok(path) = std::env::var("PS_DATEL_FW") else {
        eprintln!("PS_DATEL_FW absent : test sauté");
        return;
    };
    let mut img = std::fs::read(path).unwrap();
    let kb = img.len().div_ceil(PAGE);
    assert_eq!(kb, 11);
    img.resize(kb * PAGE, 0xFF);
    let v: Vec<u32> = img[..16].as_chunks::<4>().0.iter().map(|w| u32::from_le_bytes(*w)).collect();
    check_vectors(&v.try_into().unwrap(), FLASH_BASE + img.len() as u32).unwrap();
    let mut f = MockFlash::new();
    run(&img, &mut f).unwrap();
    assert!(flash_matches(&f, &img));
}
