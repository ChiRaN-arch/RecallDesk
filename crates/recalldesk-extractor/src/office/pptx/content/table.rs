use super::*;

impl Parser<'_, '_> {
    pub(super) fn table(&mut self, index: usize, shape_id: u32, hidden: bool) -> Result<()> {
        self.work.check()?;
        let cap = u64::from(self.work.budget.limits.max_segments);
        add(&mut self.totals.tables, 1, cap)?;
        self.table_ordinal = self
            .table_ordinal
            .checked_add(1)
            .ok_or(OfficeError::Limit)?;
        let table_ordinal = self.table_ordinal;
        let table = self.tree.node(index);
        table.attrs(&[])?;
        if table.children.len() < 3 {
            return Err(OfficeError::Xml);
        }
        let props = self.tree.node(table.children[0]);
        if !props.is(A, "tblPr") {
            return Err(OfficeError::Xml);
        }
        self.format(table.children[0])?;
        let grid = self.tree.node(table.children[1]);
        if !grid.is(A, "tblGrid") || grid.children.is_empty() {
            return Err(OfficeError::Xml);
        }
        grid.attrs(&[])?;
        let width = grid.children.len();
        for &child in &grid.children {
            self.work.check()?;
            let column = self.tree.node(child);
            if !column.is(A, "gridCol") {
                return Err(OfficeError::Unsupported);
            }
            column.attrs(&["w"])?;
            column.leaf()?;
            positive(column.attr("w").ok_or(OfficeError::Xml)?)?;
        }
        let rows = &table.children[2..];
        let slots = width.checked_mul(rows.len()).ok_or(OfficeError::Limit)?;
        // Declared geometry never drives allocation beyond admitted physical slots.
        add(&mut self.totals.rows, rows.len() as u64, cap)?;
        add(&mut self.totals.cells, slots as u64, cap)?;
        self.totals.retain(
            (slots as u64)
                .checked_mul(std::mem::size_of::<Option<(usize, usize)>>() as u64)
                .ok_or(OfficeError::Limit)?,
            self.work.budget,
        )?;
        let mut owners = Vec::new();
        owners
            .try_reserve_exact(slots)
            .map_err(|_| OfficeError::Limit)?;
        owners.resize(slots, None);
        for (r, &row_index) in rows.iter().enumerate() {
            self.work.check()?;
            let row = self.tree.node(row_index);
            if !row.is(A, "tr") || row.children.len() != width {
                return Err(OfficeError::Xml);
            }
            row.attrs(&["h"])?;
            positive(row.attr("h").ok_or(OfficeError::Xml)?)?;
            for (c, &cell_index) in row.children.iter().enumerate() {
                self.work.check()?;
                let cell = self.tree.node(cell_index);
                if !cell.is(A, "tc") || cell.children.len() != 2 {
                    return Err(OfficeError::Xml);
                }
                cell.attrs(&["gridSpan", "rowSpan", "hMerge", "vMerge"])?;
                let columns = cell
                    .attr("gridSpan")
                    .map(positive)
                    .transpose()?
                    .unwrap_or(1) as usize;
                let row_count =
                    cell.attr("rowSpan").map(positive).transpose()?.unwrap_or(1) as usize;
                let horizontal = cell
                    .attr("hMerge")
                    .map(boolean)
                    .transpose()?
                    .unwrap_or(false);
                let vertical = cell
                    .attr("vMerge")
                    .map(boolean)
                    .transpose()?
                    .unwrap_or(false);
                match owners[r * width + c] {
                    Some((anchor_row, anchor_column)) => {
                        if horizontal != (c > anchor_column)
                            || vertical != (r > anchor_row)
                            || columns != 1
                            || row_count != 1
                        {
                            return Err(OfficeError::Unsupported);
                        }
                    }
                    None => {
                        if horizontal || vertical {
                            return Err(OfficeError::Xml);
                        }
                        let end_row = r
                            .checked_add(row_count)
                            .filter(|n| *n <= rows.len())
                            .ok_or(OfficeError::Xml)?;
                        let end_column = c
                            .checked_add(columns)
                            .filter(|n| *n <= width)
                            .ok_or(OfficeError::Xml)?;
                        for rr in r..end_row {
                            for cc in c..end_column {
                                self.work.check()?;
                                let slot = &mut owners[rr * width + cc];
                                if slot.replace((r, c)).is_some() {
                                    return Err(OfficeError::Xml);
                                }
                            }
                        }
                    }
                }
                if !self.tree.node(cell.children[0]).is(A, "txBody")
                    || !self.tree.node(cell.children[1]).is(A, "tcPr")
                {
                    return Err(OfficeError::Xml);
                }
                self.format(cell.children[1])?;
                // Emit each physical cell's stored paragraphs once, including
                // continuation text. Never copy an anchor into covered cells.
                self.text_body(
                    cell.children[0],
                    shape_id,
                    Some(CellLocation {
                        table: table_ordinal,
                        row: ordinal(r)?,
                        cell: ordinal(c)?,
                    }),
                    hidden,
                    TextTarget::Slide,
                )?;
            }
        }
        Ok(())
    }
}
