//! A weight patch with a receipt, a verification, and an undo.
//!
//! The weight-space-programming literature (WeightCode, effl-lab's WSP, the
//! "Astra" edits) installs capabilities by writing bytes into a model's tensor
//! file. What none of it produces is a record a third party can check: what
//! changed, what did **not** change, and how to put it back.
//!
//! This is the smallest thing that answers those three questions on a real
//! GGUF, using only what `physis-act` already has — a `Snapshot` (sha256 per
//! file) as the oracle and `Transaction`'s rule that a change is not finished
//! until it can be reversed.
//!
//! It deliberately does **not** claim the patch does anything useful. A patch
//! that removes a reasoning loop is a *behavioral* claim, and this program
//! cannot check it — it has no way to run the model. `physis`'s rule is that an
//! unchecked claim is `UNVERIFIABLE`, never `PASS`, so the receipt says exactly
//! that at the end.
//!
//! ```text
//! cargo run -p physis-act --example weight_patch -- /mnt/models/model.gguf /mnt/scratch
//! ```

use std::io::{Read, Seek, SeekFrom, Write};

use anyhow::{Context, Result};
use sha2::{Digest, Sha256};

use physis_act::entity::Snapshot;

/// Bytes patched. Small on purpose: the point is the receipt, not the effect.
const PATCH_LEN: u64 = 64;

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let model = args
        .next()
        .context("usage: weight_patch <model.gguf> <scratch-dir>")?;
    let scratch = args
        .next()
        .context("usage: weight_patch <model.gguf> <scratch-dir>")?;

    patch_and_verify(
        &std::path::PathBuf::from(model),
        &std::path::PathBuf::from(scratch),
    )
}

/// The whole receipt, on one file. Extracted from `main` so a test can run it
/// on a kilobyte instead of a 1.1 G model — the arithmetic and the guards are
/// the same either way, and only the hashing cost scales.
fn patch_and_verify(model: &std::path::Path, scratch: &std::path::Path) -> Result<()> {
    anyhow::ensure!(model.is_file(), "not a file: {}", model.display());
    std::fs::create_dir_all(scratch)?;

    // Work on a copy. A patch that can only be tested on the original is a
    // patch nobody should run.
    //
    // Always refresh the copy rather than reusing one: a second run with a
    // *different* model used to verify the stale copy, so the receipt's sha256
    // described a file nobody had passed in.
    let work = scratch.join(model.file_name().context("model has no file name")?);

    // Refuse before copying, not after. `std::fs::copy(p, p)` does not error —
    // measured on this host it truncates the file to 0 bytes and returns
    // `Ok(0)` — so a scratch of "." next to the model silently destroyed the
    // input: 2048 bytes in, `Error: file too small to patch: 0 bytes` out, file
    // already gone. The check is "is the copy the original", by canonical path.
    let model_real = std::fs::canonicalize(model)?;
    let work_real = std::fs::canonicalize(scratch)
        .unwrap_or_else(|_| scratch.to_path_buf())
        .join(work.file_name().context("model has no file name")?);
    anyhow::ensure!(
        work_real != model_real,
        "the scratch dir resolves the copy onto the model itself ({}): patching \
         there edits the original in place, and refreshing the copy truncates it \
         to 0 bytes. Pass a separate scratch directory.",
        model.display()
    );

    std::fs::copy(model, &work)?;
    let len = std::fs::metadata(&work)?.len();
    // A copy that came back a different length means the copy step lied; refuse
    // rather than emit a receipt about the wrong bytes.
    anyhow::ensure!(
        len == std::fs::metadata(&model_real)?.len(),
        "the copy is {len} bytes but the model is {}: refusing to verify the \
         wrong file",
        std::fs::metadata(&model_real)?.len()
    );
    anyhow::ensure!(len > 4 * PATCH_LEN, "file too small to patch: {len} bytes");

    // 1. The model, observed before anything is touched.
    //
    // Say so before hashing, not after. `Snapshot::of` reads and hashes the
    // whole file with no output of its own, so on a 1.1 G model the previous
    // version sat silent for minutes and looked hung.
    println!("== model      {}", work.display());
    println!("   bytes      {len}");
    println!("   observing  (hashing {len} bytes, no output until done)");
    let before = Snapshot::of(scratch)?;
    let before_entry = before
        .get(work.file_name().unwrap().to_string_lossy().as_ref())
        .context("the copy is not in the snapshot")?
        .clone();
    println!("   sha256     {}", before_entry.sha256);

    // 2. The patch: 64 zero bytes in the middle of the tensor data, which is
    //    where a weight-space edit lands. Read the original first, because the
    //    undo needs it.
    let offset = (len / 2) & !63; // 64-byte aligned, like a cache line
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&work)?;
    let original = read_at(&mut file, offset, PATCH_LEN)?;
    let original_sha = sha256(&original);
    write_at(&mut file, offset, &vec![0u8; PATCH_LEN as usize])?;
    file.sync_all()?;
    println!("-- patch      {PATCH_LEN} bytes -> zeros at offset {offset}");
    println!("   range before sha256 {}", original_sha);

    // 3. Verify structurally, and only structurally. The oracle is a fresh
    //    observation of the directory, not the patcher's own word.
    println!("-- observing  (re-hashing {len} bytes)");
    let after = Snapshot::of(scratch)?;
    let after_entry = after
        .get(work.file_name().unwrap().to_string_lossy().as_ref())
        .context("the copy vanished")?
        .clone();
    let divergences = before.diff(&after);
    println!(
        "-- reconcile  {} divergence(s), {} entries",
        divergences.len(),
        after.entries.len()
    );
    for d in &divergences {
        println!("   {}", d.describe());
    }
    anyhow::ensure!(
        divergences.len() == 1,
        "exactly one file may change, got {}",
        divergences.len()
    );
    anyhow::ensure!(
        after_entry.bytes == before_entry.bytes,
        "the patch changed the file length: {} -> {}",
        before_entry.bytes,
        after_entry.bytes
    );

    // 4. Only the declared range changed. This is the claim the receipt has to
    //    earn: hash the bytes outside the patch and compare with the original.
    let mut file = std::fs::OpenOptions::new().read(true).open(&work)?;
    let head = sha256(&read_at(&mut file, 0, offset)?);
    let tail = sha256(&read_at(
        &mut file,
        offset + PATCH_LEN,
        len - offset - PATCH_LEN,
    )?);
    let mut original_file = std::fs::File::open(model)?;
    let head_before = sha256(&read_at(&mut original_file, 0, offset)?);
    let tail_before = sha256(&read_at(
        &mut original_file,
        offset + PATCH_LEN,
        len - offset - PATCH_LEN,
    )?);
    println!("-- range proof");
    println!(
        "   [0,{offset})            {}",
        if head == head_before {
            "identical"
        } else {
            "CHANGED"
        }
    );
    println!(
        "   [{},{len})        {}",
        offset + PATCH_LEN,
        if tail == tail_before {
            "identical"
        } else {
            "CHANGED"
        }
    );
    anyhow::ensure!(head == head_before, "bytes before the patch changed");
    anyhow::ensure!(tail == tail_before, "bytes after the patch changed");
    let patched = read_at(&mut file, offset, PATCH_LEN)?;
    anyhow::ensure!(
        patched.iter().all(|b| *b == 0),
        "the declared range does not hold the patched bytes"
    );
    println!(
        "   [{offset},{})  holds the patched bytes",
        offset + PATCH_LEN
    );

    // 5. Undo, and prove it exactly: the whole file's sha256 must return to
    //    what it was. A receipt without this is a receipt for a one-way door.
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&work)?;
    write_at(&mut file, offset, &original)?;
    file.sync_all()?;
    drop(file);
    println!("-- observing  (re-hashing {len} bytes to verify the undo)");
    let restored = Snapshot::of(scratch)?;
    let restored_entry = restored
        .get(work.file_name().unwrap().to_string_lossy().as_ref())
        .context("the copy vanished")?
        .clone();
    println!("-- undo       sha256 {}", restored_entry.sha256);
    anyhow::ensure!(
        restored_entry.sha256 == before_entry.sha256,
        "the undo did not restore the file: {} != {}",
        restored_entry.sha256,
        before_entry.sha256
    );
    println!("   restored byte-for-byte");

    // 6. The honest verdict, and the part everyone actually wants is not here.
    println!();
    println!("verdict   structural: PASS — the declared range changed, nothing else did, and the undo is exact");
    println!("          behavioural: UNVERIFIABLE — whether this patch removes a reasoning loop");
    println!("                       is a claim about the model's output, and nothing in this");
    println!("                       program runs the model. physis must not promote it.");
    Ok(())
}

fn read_at(file: &mut std::fs::File, offset: u64, len: u64) -> Result<Vec<u8>> {
    file.seek(SeekFrom::Start(offset))?;
    let mut buf = vec![0u8; len as usize];
    file.read_exact(&mut buf)?;
    Ok(buf)
}

fn write_at(file: &mut std::fs::File, offset: u64, bytes: &[u8]) -> Result<()> {
    file.seek(SeekFrom::Start(offset))?;
    file.write_all(bytes)?;
    Ok(())
}

fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A kilobyte of deterministic bytes. Deterministic matters: a random file
    /// would make a failure impossible to reproduce from this test alone.
    fn kilobyte() -> Vec<u8> {
        (0..1024u32).map(|i| (i % 251) as u8).collect()
    }

    #[test]
    fn a_patch_is_proven_and_undone_on_a_small_file() {
        let dir = tempfile::tempdir().expect("scratch");
        let model = dir.path().join("model.gguf");
        let scratch = dir.path().join("work");
        let original = kilobyte();
        std::fs::write(&model, &original).expect("write model");

        patch_and_verify(&model, &scratch).expect("the receipt must hold");

        // The work happened on a copy: the input is untouched, which is what
        // makes running this on a real model safe.
        assert_eq!(std::fs::read(&model).unwrap(), original);
        // And the copy the tool left behind is byte-identical to the original
        // after its own undo — the claim the receipt makes in words.
        let work = scratch.join("model.gguf");
        assert_eq!(std::fs::read(&work).unwrap(), original);
    }

    #[test]
    fn a_file_with_no_room_for_an_aligned_range_is_refused_by_name() {
        // The guard exists so a 12-byte "model" fails with a reason rather than
        // underflowing `len - offset - PATCH_LEN`.
        let dir = tempfile::tempdir().expect("scratch");
        let model = dir.path().join("tiny.gguf");
        std::fs::write(&model, vec![0u8; 12]).expect("write model");
        let err = patch_and_verify(&model, &dir.path().join("work")).unwrap_err();
        assert!(
            err.to_string().contains("too small"),
            "the refusal must say why: {err}"
        );
    }

    #[test]
    fn a_second_run_with_a_different_model_does_not_verify_the_stale_copy() {
        // This was a real defect: `if !work.exists()` reused the copy, so a
        // second model's run hashed and patched the *first* model's bytes and
        // emitted a confident receipt about a file nobody passed in.
        //
        // The collision is the ordinary one: same file name, two models, one
        // scratch dir — exactly what "compare model A and model B" looks like.
        let dir = tempfile::tempdir().expect("scratch");
        let scratch = dir.path().join("work");
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let first = a.join("model.gguf");
        let second = b.join("model.gguf");
        std::fs::write(&first, kilobyte()).expect("write first");
        std::fs::write(&second, vec![0xABu8; 1024]).expect("write second");

        patch_and_verify(&first, &scratch).expect("first receipt");
        patch_and_verify(&second, &scratch).expect("second receipt");

        let copy = std::fs::read(scratch.join("model.gguf")).expect("copy");
        assert_eq!(
            copy,
            std::fs::read(&second).unwrap(),
            "the second run verified and patched a stale copy instead of the \
             model it was given"
        );
    }

    #[test]
    fn a_scratch_dir_that_is_the_models_own_directory_is_refused_not_destroyed() {
        // Measured: `std::fs::copy(p, p)` truncates to 0 bytes and returns
        // Ok(0). With `scratch = "."` next to the model, refreshing the copy
        // therefore destroyed the input — 2048 bytes in, "file too small" out,
        // file already gone. The guard has to run before the copy.
        let dir = tempfile::tempdir().expect("scratch");
        let model = dir.path().join("model.gguf");
        let original = kilobyte();
        std::fs::write(&model, &original).expect("write model");

        let err = patch_and_verify(&model, dir.path()).unwrap_err();
        assert!(
            err.to_string()
                .contains("scratch dir resolves the copy onto the model"),
            "the refusal must name the reason: {err}"
        );
        assert_eq!(
            std::fs::read(&model).unwrap(),
            original,
            "the input must still be intact after the refusal"
        );
    }

    #[test]
    fn a_missing_model_is_refused_rather_than_created() {
        let dir = tempfile::tempdir().expect("scratch");
        let err = patch_and_verify(&dir.path().join("absent.gguf"), &dir.path().join("work"))
            .unwrap_err();
        assert!(err.to_string().contains("not a file"), "{err}");
    }

    #[test]
    fn the_receipt_never_edits_the_model_it_was_pointed_at() {
        // The tool works on a copy. If it ever patched in place, the input's
        // sha256 would move and this test would be the only thing that noticed.
        let dir = tempfile::tempdir().expect("scratch");
        let model = dir.path().join("model.gguf");
        std::fs::write(&model, kilobyte()).expect("write model");
        let before = Snapshot::of(dir.path()).expect("snapshot");

        patch_and_verify(&model, &dir.path().join("work")).expect("receipt");
        let after = Snapshot::of(dir.path()).expect("snapshot");

        let model_entry = after.get("model.gguf").expect("the model is still there");
        assert_eq!(
            model_entry.sha256,
            before.get("model.gguf").expect("model").sha256,
            "the input file was modified: either the tool patched in place, or \
             the undo was not applied to the copy"
        );
    }
}
