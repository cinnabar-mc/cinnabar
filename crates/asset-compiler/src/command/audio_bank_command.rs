//! `assetc audio-bank`: packs the sound routing JSON and encoded sound files into MCBESND1.

use std::path::Path;

use super::{validate_output_bundle, write_output_bundle};

pub(super) fn compile_audio_bank_command(
    pack: &Path,
    music_pack: Option<&Path>,
    out: &Path,
    report: &Path,
) -> Result<String, Box<dyn std::error::Error>> {
    validate_output_bundle(out, report)?;
    let compiled = pack_compiler::compile_audio_bank(pack, music_pack)?;
    let mut report_bytes = serde_json::to_vec_pretty(&compiled.report)?;
    report_bytes.push(b'\n');
    write_output_bundle(&[(out, &compiled.bytes), (report, &report_bytes)])?;
    Ok(format!(
        "packed {} sound files ({} from local music pack, {} skipped) to {} and {}",
        compiled.report.files,
        compiled.report.music_files,
        compiled.report.skipped_files,
        out.display(),
        report.display()
    ))
}
