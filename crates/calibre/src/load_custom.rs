use super::load::map_datatype;
use super::norms::{CalibreData, CustomColumn, is_valid_ident, table_columns, table_exists};
use sqlx::{Row, SqlitePool};
use std::collections::HashMap;

pub(crate) async fn load_custom_columns(
    pool: &SqlitePool,
    warnings: &mut Vec<String>,
    data: &mut CalibreData,
) -> anyhow::Result<()> {
    // Custom columns.
    if !table_exists(pool, "custom_columns").await? {
        warnings.push(
            "calibre database missing table 'custom_columns'; skipping custom columns".to_string(),
        );
    } else {
        let cc_cols = table_columns(pool, "custom_columns").await?;
        if !cc_cols.contains("num") || !cc_cols.contains("datatype") {
            warnings.push(
                "custom_columns table lacks num/datatype columns; skipping custom columns"
                    .to_string(),
            );
        } else {
            let rows = sqlx::query("SELECT * FROM custom_columns")
                .fetch_all(pool)
                .await
                .map_err(|e| anyhow::anyhow!("reading calibre custom_columns: {e}"))?;
            for r in &rows {
                let num: Option<i64> = r.try_get("num").ok();
                let datatype: Option<String> = r.try_get("datatype").ok();
                let (Some(num), Some(datatype)) = (num, datatype) else {
                    warnings.push("custom column without num/datatype; skipping".to_string());
                    continue;
                };
                let Some(mapped) = map_datatype(&datatype) else {
                    warnings.push(format!(
                        "custom column {num} has unknown datatype '{datatype}'; skipping column"
                    ));
                    continue;
                };
                let label: Option<String> = r.try_get::<Option<String>, _>("label").ok().flatten();
                let name: Option<String> = r.try_get::<Option<String>, _>("name").ok().flatten();
                let slug = label
                    .as_ref()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .or_else(|| name.as_ref().map(|s| s.trim().to_string()))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| format!("custom_{num}"));
                let label_display = name
                    .as_ref()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| slug.clone());
                let multi: bool = r
                    .try_get::<Option<i64>, _>("is_multiple")
                    .ok()
                    .flatten()
                    .is_some_and(|v| v != 0);
                let table_name = format!("custom_column_{num}");
                if !is_valid_ident(&table_name) {
                    warnings.push(format!(
                        "custom column {num} has invalid table name; skipping column"
                    ));
                    continue;
                }
                if !table_exists(pool, &table_name).await? {
                    warnings.push(format!(
                        "custom column table '{table_name}' missing; skipping column"
                    ));
                    continue;
                }
                let cols = table_columns(pool, &table_name).await?;
                if !cols.contains("book") || !cols.contains("val") {
                    warnings.push(format!(
                        "custom column table '{table_name}' lacks book/val columns; skipping column"
                    ));
                    continue;
                }
                let sql = format!("SELECT book, CAST(val AS TEXT) AS val FROM {table_name}");
                let vrows = sqlx::query(sqlx::AssertSqlSafe(sql))
                    .fetch_all(pool)
                    .await
                    .map_err(|e| anyhow::anyhow!("reading calibre {table_name}: {e}"))?;
                let mut values: HashMap<i64, Vec<String>> = HashMap::new();
                for vr in &vrows {
                    let book: Option<i64> = vr.try_get("book").ok();
                    let val: Option<String> = vr.try_get("val").ok();
                    if let (Some(book), Some(val)) = (book, val)
                        && !val.trim().is_empty()
                    {
                        values.entry(book).or_default().push(val);
                    }
                }
                data.customs.push(CustomColumn {
                    num,
                    key: format!("calibre:{slug}"),
                    label_display,
                    datatype_raw: datatype.trim().to_string(),
                    mapped_type: mapped.to_string(),
                    multi,
                    field_id: None,
                    values,
                });
            }
        }
    }
    Ok(())
}
