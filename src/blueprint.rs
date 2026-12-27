//! Read selected versioned editor packages without loading Unreal or executing bytecode.
use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

/// Upper bound on one trusted local asset, in bytes.
const MAX_ASSET: u64 = 256 * 1024 * 1024;
/// UE5 packages with full property type names.
const FULL_TYPES: i32 = 1012;
/// The older layout verified against editor assets.
const LEGACY: i32 = 1004;
/// Guard against allocation amplification by corrupt counts.
const MAX_ROWS: usize = 200_000;

/// Cursor restricted to a header, export, or property payload.
struct Cursor<'data>(&'data [u8]);

impl<'data> Cursor<'data> {
    /// Isolate a subrange before interpreting any of its fields.
    fn take(&mut self, count: usize) -> Result<&'data [u8]> {
        let (part, rest) = self.0.split_at_checked(count).context("truncated asset")?;
        self.0 = rest;
        Ok(part)
    }

    /// Read a tag flag.
    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    /// Read a signed index, count or file version.
    fn integer(&mut self) -> Result<i32> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into()?))
    }

    /// Reject negative lengths and offsets.
    fn length(&mut self) -> Result<usize> {
        Ok(self.integer()?.try_into()?)
    }

    /// Read a 64-bit serial offset.
    fn offset(&mut self) -> Result<usize> {
        Ok(i64::from_le_bytes(self.take(8)?.try_into()?).try_into()?)
    }

    /// Table count and absolute file offset.
    fn table(&mut self) -> Result<(usize, usize)> {
        let count = self.length()?;
        ensure!(count <= MAX_ROWS, "unreasonable table count");
        Ok((count, self.length()?))
    }

    /// FString uses a signed count that includes the terminator.
    fn string(&mut self) -> Result<String> {
        let count = self.integer()?;
        ensure!(count.unsigned_abs() <= 4096, "oversized asset string");
        if count == 0 {
            return Ok(String::new());
        }
        if count > 0 {
            let bytes = self.take(count as usize)?;
            ensure!(bytes.last() == Some(&0), "unterminated string");
            return Ok(std::str::from_utf8(&bytes[..bytes.len() - 1])?.to_owned());
        }
        let bytes = self.take(count.unsigned_abs() as usize * 2)?;
        ensure!(bytes.ends_with(&[0, 0]), "unterminated wide string");
        Ok(String::from_utf16(
            &bytes[..bytes.len() - 2]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .collect::<Vec<_>>(),
        )?)
    }

    /// Resolve a serialized name and its optional instance number.
    fn name(&mut self, names: &[String]) -> Result<String> {
        let name = names.get(self.length()?).context("bad name index")?;
        let number = self.length()?;
        Ok(if number == 0 {
            name.clone()
        } else {
            format!("{name}_{}", number - 1)
        })
    }

    /// Read only the fields needed to identify a call node or its member reference.
    fn fields(&mut self, names: &[String], modern: bool, root: bool) -> Result<Value> {
        if modern && root {
            ensure!(self.byte()? == 0, "unsupported root flags");
        }
        let mut fields = json!({});
        for _ in 0..4096 {
            let name = self.name(names)?;
            if name == "None" {
                return Ok(fields);
            }
            let kind = self.name(names)?;
            let mut structure = String::new();
            let size;
            let mut flags = 0;
            if modern {
                let mut pending = self.length()?;
                for index in 0..64 {
                    if pending == 0 {
                        break;
                    }
                    let part = self.name(names)?;
                    if index == 0 {
                        structure = part;
                    }
                    pending = pending - 1 + self.length()?;
                }
                ensure!(pending == 0, "oversized type tree");
                size = self.length()?;
                flags = self.byte()?;
                ensure!(flags & 0xc4 == 0, "unsupported property flags");
                if flags & 1 != 0 {
                    self.take(4)?;
                }
                if flags & 2 != 0 {
                    self.take(16)?;
                }
            } else {
                size = self.length()?;
                self.take(4)?;
                match kind.as_str() {
                    "StructProperty" => {
                        structure = self.name(names)?;
                        self.take(16)?;
                    }
                    "BoolProperty" => {
                        if self.byte()? != 0 {
                            flags = 16;
                        }
                    }
                    "ArrayProperty" | "SetProperty" | "ByteProperty" | "EnumProperty"
                    | "OptionalProperty" => {
                        self.take(8)?;
                    }
                    "MapProperty" => {
                        self.take(16)?;
                    }
                    _ => {}
                }
                if self.byte()? != 0 {
                    self.take(16)?;
                }
            }
            let mut payload = Cursor(self.take(size)?);
            if flags & 0x28 != 0 {
                continue;
            }
            match (root, name.as_str(), kind.as_str()) {
                (true, "FunctionReference", "StructProperty") if structure == "MemberReference" => {
                    fields = payload.fields(names, modern, false)?;
                }
                (false, "MemberName", "NameProperty") if size == 8 => {
                    fields["function"] = json!(payload.name(names)?)
                }
                (false, "MemberParent", "ObjectProperty") if size == 4 => {
                    fields["parent_index"] = json!(payload.integer()?)
                }
                (false, "bSelfContext", "BoolProperty") => {
                    fields["self_context"] = json!(flags & 16 != 0)
                }
                _ => {}
            }
        }
        bail!("unterminated property sequence")
    }
}

/// Resolve an import without treating exports or null references as imports.
fn imported(index: i32, imports: &[Value]) -> Option<&Value> {
    let position = index.checked_neg()?.checked_sub(1)?;
    imports.get(usize::try_from(position).ok()?)
}

/// Keep package imports separate from serialized graph nodes.
fn parse(bytes: &[u8]) -> Result<Value> {
    let mut header = Cursor(bytes);
    ensure!(
        header.integer()? as u32 == 0x9e2a83c1,
        "expected a little-endian Unreal package"
    );
    ensure!(
        matches!(header.integer()?, -8 | -9),
        "unsupported package format"
    );
    header.take(4)?;
    ensure!(header.integer()? == 522, "unsupported UE4 package version");
    let version = header.integer()?;
    ensure!(
        version == LEGACY || (FULL_TYPES..=1018).contains(&version),
        "unsupported UE5 version {version}"
    );
    ensure!(
        header.integer()? == 0,
        "custom licensee packages are unsupported"
    );
    let early = if version >= 1016 {
        header.take(20)?;
        Some(header.length()?)
    } else {
        None
    };
    let custom = header.length()?;
    header.take(custom * 20)?;
    let length = if let Some(length) = early {
        length
    } else {
        header.length()?
    };
    let tables = bytes.get(..length).context("invalid header size")?;
    let package = header.string()?;
    ensure!(
        header.integer()? as u32 & 0x80002200 == 0,
        "cooked or filtered package"
    );
    let (name_count, name_start) = header.table()?;
    if version >= 1008 {
        header.take(8)?;
    }
    header.string()?;
    header.take(8)?;
    let (export_count, export_start) = header.table()?;
    let (import_count, import_start) = header.table()?;
    let mut name_table = Cursor(tables.get(name_start..).context("missing name map")?);
    let mut names = Vec::new();
    for _ in 0..name_count {
        names.push(name_table.string()?);
        name_table.take(4)?;
    }
    let mut imports = Vec::new();
    let mut import_table = Cursor(tables.get(import_start..).context("missing import map")?);
    for _ in 0..import_count {
        let class_package = import_table.name(&names)?;
        let class = import_table.name(&names)?;
        let outer = import_table.integer()?;
        let name = import_table.name(&names)?;
        import_table.take(12)?;
        imports
            .push(json!({"class_package":class_package,"class":class,"outer":outer,"name":name}));
    }
    let modern = version >= FULL_TYPES;
    let stride = if modern { 112 } else { 108 };
    let mut exports = Cursor(tables.get(export_start..).context("missing export map")?);
    let mut calls = Vec::new();
    let mut skipped = Vec::new();
    let mut scanned = 0usize;
    for index in 0..export_count {
        let mut export = Cursor(exports.take(stride)?);
        let Some(class) = imported(export.integer()?, &imports) else {
            continue;
        };
        if !matches!(
            class["name"].as_str(),
            Some(
                "K2Node_CallFunction"
                    | "K2Node_CallParentFunction"
                    | "K2Node_CallArrayFunction"
                    | "K2Node_CallFunctionOnMember"
                    | "K2Node_Message"
                    | "K2Node_PromotableOperator"
            )
        ) || class["class"] != "Class"
        {
            continue;
        }
        let outer = class["outer"].as_i64().context("missing class owner")? as i32;
        if !imported(outer, &imports).is_some_and(|owner| owner["name"] == "/Script/BlueprintGraph")
        {
            continue;
        }
        export.take(12)?;
        let node = export.name(&names)?;
        export.take(4)?;
        let size = export.offset()?;
        let offset = export.offset()?;
        ensure!(
            offset >= length && size <= bytes.len().saturating_sub(offset) && offset <= bytes.len(),
            "bad export bounds"
        );
        let payload = &bytes[offset..offset + size];
        let script = if modern {
            export.take(52)?;
            let start = export.offset()?;
            let end = export.offset()?;
            payload.get(start..end).context("bad script bounds")?
        } else {
            payload
        };
        scanned += script.len();
        ensure!(scanned <= bytes.len(), "overlapping exports");
        match Cursor(script).fields(&names, modern, true) {
            Ok(mut fields) if fields["function"].is_string() && fields["function"] != "None" => {
                fields["node"] = json!(node);
                fields["node_class"] = class["name"].clone();
                fields["resolution"] = json!("candidate");
                fields["export"] = json!(index + 1);
                fields["offset"] = json!(offset);
                if let Some(parent) = fields["parent_index"]
                    .as_i64()
                    .and_then(|value| imported(value as i32, &imports))
                {
                    fields["owner"] = parent["name"].clone();
                }
                calls.push(fields);
            }
            Ok(_) => skipped.push(json!({"node":node,"reason":"missing function reference"})),
            Err(error) => skipped.push(json!({"node":node,"reason":error.to_string()})),
        }
    }
    let functions: Vec<_> = imports
        .iter()
        .filter(|item| item["class"] == "Function")
        .collect();
    Ok(
        json!({"package":package,"version":version,"names":name_count,"imports":import_count,
        "function_imports":functions,"call_nodes":calls,"skipped":skipped,"runtime":"unverified",
        "scope":"serialized FunctionReference on supported BlueprintGraph call nodes","fallback":true}),
    )
}

/// Read a bounded standalone asset. No asset code is loaded by this command.
pub fn inspect(path: &Path) -> Result<Value> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(MAX_ASSET + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= MAX_ASSET, "asset too large");
    parse(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Corrupt sizes, versions and missing name references must fail closed.
    #[test]
    fn rejects_truncation_and_invalid_indices() {
        for size in 0..32 {
            assert!(parse(&[0; 32][..size]).is_err());
        }
        assert!(Cursor(&i32::MIN.to_le_bytes()).string().is_err());
        assert!(Cursor(&[0; 8]).name(&[]).is_err());
        assert_eq!(imported(i32::MIN, &[]), None);
    }

    /// Synthetic modern properties include a decoy string outside the typed field.
    #[test]
    fn reads_only_nested_member_names() -> Result<()> {
        let names = [
            "None",
            "FunctionReference",
            "StructProperty",
            "MemberReference",
            "MemberName",
            "NameProperty",
            "Execute",
            "Decoy",
        ]
        .map(str::to_owned);
        let mut bytes = vec![0];
        let write = |values: &[i32]| {
            values
                .iter()
                .flat_map(|item| item.to_le_bytes())
                .collect::<Vec<_>>()
        };
        bytes.extend(write(&[1, 0, 2, 0, 1, 3, 0, 0, 41]));
        bytes.push(0);
        bytes.extend(write(&[4, 0, 5, 0, 0, 8]));
        bytes.push(0);
        bytes.extend(write(&[6, 0, 0, 0, 0, 0, 7, 0]));
        assert_eq!(
            Cursor(&bytes).fields(&names, true, true)?["function"],
            "Execute"
        );
        assert!(Cursor(&bytes[..60]).fields(&names, true, true).is_err());
        Ok(())
    }
}
