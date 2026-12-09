//! Logique du firmware open source de la PowerSaves, sans matériel.
//!
//! Tout ce qui décide (lecture des rapports HID, enchaînement des commandes, mise à jour de la
//! flash) est ici, en `no_std`, et testé sur le Mac. Le firmware ne fournit que les accès au
//! matériel, à travers les traits [`engine::Hw`] et [`update::Flash`].
//!
//! Référence du comportement à reproduire : `docs/powersaves-firmware.md`, sections 4 et 6
//! (firmware Datel v1.55 désassemblé).
#![cfg_attr(not(test), no_std)]

pub mod boot;
pub mod engine;
pub mod report;
pub mod seal;
pub mod update;

/// Taille d'un rapport HID (entrée comme sortie), sans identifiant de rapport.
pub const REPORT: usize = 64;

/// Un rapport HID de 64 octets.
pub type Report = [u8; REPORT];
