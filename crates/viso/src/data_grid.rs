//! The standard `DataGrid` widget a `.vs` view names: the
//! [`DataGrid`](viso_widgets::DataGrid) widget, built in Rust for the view.
//!
//! The node's `rows` are its data, each row its cells' text in the order of
//! its `columns`. A press on a sortable header sorts the rows by that
//! column, numbers by their value and other text by its letters, without
//! the view: the grid keeps which data row each row on screen shows, and
//! every row it reports — selected or activated — is the data row's place
//! in `rows`. New rows keep the sort and the rows selected; `selected` is
//! reported as the user changes it and set as the view tells it; new
//! `columns` or a new `label` build the grid again.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::rc::Rc;

use viso_behavior::Value;
use viso_ui::{BuildCx, NodeId, SortOrder, StateWriter, StructureCx, TextAlign};
use viso_view::{RustWidget, WidgetEvents, WidgetImpl};
use viso_widgets::{DataGridHandle, GridColumn, data_grid, grid_column};

/// The standard `DataGrid` widget's implementation.
pub(crate) const DATA_GRID: WidgetImpl = WidgetImpl {
    name: "DataGrid",
    new: || Box::<Shown>::default(),
};

/// Its own properties' places, as the schema declares them.
const ROWS: usize = 0;
const COLUMNS: usize = 1;
const SELECTED: usize = 2;
const LABEL: usize = 3;

/// Its own events' places.
const SELECTED_CHANGED: usize = 0;
const SORTED: usize = 1;
const ACTIVATED: usize = 2;

/// The rows, the data row each row on screen shows, and the data rows
/// selected.
#[derive(Default)]
struct Table {
    rows: Value,
    /// Row `i` on screen shows data row `order[i]`.
    order: Vec<usize>,
    sort: Option<(usize, SortOrder)>,
    selected: Vec<usize>,
}

impl Table {
    fn len(&self) -> usize {
        match &self.rows {
            Value::List(rows) => rows.len(),
            _ => 0,
        }
    }

    /// Data row `row`'s text in `column`.
    fn text(&self, row: usize, column: usize) -> &str {
        let Value::List(rows) = &self.rows else {
            return "";
        };
        match rows.get(row) {
            Some(Value::List(cells)) => cells
                .get(column)
                .and_then(Value::as_str)
                .unwrap_or_default(),
            _ => "",
        }
    }

    /// Lays the rows out in their data order, then sorted as `sort` says.
    fn arrange(&mut self, sort: Option<(usize, SortOrder)>) {
        self.sort = sort;
        let mut order: Vec<usize> = (0..self.len()).collect();
        if let Some((column, way)) = sort {
            // Each cell read once, not once a comparison.
            let keys: Vec<SortKey<'_>> = (0..self.len())
                .map(|row| SortKey::of(self.text(row, column)))
                .collect();
            order.sort_by(|&a, &b| keys[a].compare(&keys[b]));
            if way == SortOrder::Descending {
                order.reverse();
            }
        }
        self.order = order;
    }

    /// The data rows the rows on screen `shown` show.
    fn data_rows(&self, shown: &[usize]) -> Vec<usize> {
        let mut rows: Vec<usize> = shown
            .iter()
            .filter_map(|&r| self.order.get(r).copied())
            .collect();
        rows.sort_unstable();
        rows
    }

    /// The rows on screen that show data rows `rows`.
    fn shown_rows(&self, rows: &[usize]) -> Vec<usize> {
        let mut place = vec![usize::MAX; self.order.len()];
        for (shown, &data) in self.order.iter().enumerate() {
            place[data] = shown;
        }
        rows.iter()
            .filter_map(|&r| place.get(r).copied().filter(|&p| p != usize::MAX))
            .collect()
    }
}

/// A cell's text as it sorts: the number it reads as, if it does, and its
/// letters with case aside.
struct SortKey<'a> {
    number: Option<f64>,
    folded: String,
    text: &'a str,
}

impl<'a> SortKey<'a> {
    fn of(text: &'a str) -> Self {
        SortKey {
            number: text.trim().parse::<f64>().ok(),
            folded: text.to_lowercase(),
            text,
        }
    }

    /// Two cells in sort order: as numbers where both read as one, else by
    /// their letters, case aside.
    fn compare(&self, other: &Self) -> Ordering {
        match (self.number, other.number) {
            (Some(x), Some(y)) => x.total_cmp(&y),
            _ => self
                .folded
                .cmp(&other.folded)
                .then_with(|| self.text.cmp(other.text)),
        }
    }
}

/// One data grid a view shows.
#[derive(Default)]
struct Shown {
    table: Rc<RefCell<Table>>,
    columns: Vec<GridColumn>,
    label: String,
    handle: Option<DataGridHandle>,
    node: Option<NodeId>,
    events: Option<WidgetEvents>,
}

impl Shown {
    /// The grid as the node's properties say it, its rows in the table's
    /// order.
    fn make(&mut self, cx: &mut BuildCx<'_>) {
        let handle: DataGridHandle = cx.handle();
        let rows = self.table.borrow().len();
        let text = Rc::clone(&self.table);
        let sorting = Rc::clone(&self.table);
        let told = self.events.clone().filter(|e| e.handles(SORTED));
        let mut grid = data_grid(self.label.as_str(), rows, self.columns.clone())
            .handle(handle)
            .text(move |row, column| {
                let table = text.borrow();
                let data = table.order.get(row).copied().unwrap_or(row);
                table.text(data, column).to_owned()
            })
            .on_sort(move |ev, column, way| {
                // The rows selected stay the data rows they were.
                let data = sorting.borrow().selected.clone();
                sorting.borrow_mut().arrange(Some((column, way)));
                let shown = sorting.borrow().shown_rows(&data);
                handle.select_rows(ev, &shown);
                if let Some(events) = &told {
                    let sort = Value::record(vec![
                        Value::Int(column as i64),
                        Value::bool(way == SortOrder::Descending),
                    ]);
                    events.fire(ev, SORTED, sort);
                }
            });
        let selecting = Rc::clone(&self.table);
        let events = self.events.clone();
        grid = grid.on_select(move |ev, selection| {
            let rows = selecting.borrow().data_rows(&selection.rows());
            selecting.borrow_mut().selected.clone_from(&rows);
            if let Some(events) = events.as_ref().filter(|e| e.handles(SELECTED_CHANGED)) {
                events.fire(ev, SELECTED_CHANGED, row_list(&rows));
            }
        });
        if let Some(events) = self.events.clone().filter(|e| e.handles(ACTIVATED)) {
            let table = Rc::clone(&self.table);
            grid = grid.on_activate(move |ev, row, column| {
                let data = table.borrow().order.get(row).copied().unwrap_or(row);
                let cell = Value::record(vec![Value::Int(data as i64), Value::Int(column as i64)]);
                events.fire(ev, ACTIVATED, cell);
            });
        }
        grid.build(cx);
        self.handle = Some(handle);
    }

    /// Builds the grid again inside the node, keeping its sort while its
    /// column stands and the rows selected.
    fn rebuild(&mut self, cx: &mut StructureCx<'_>) {
        let Some(node) = self.node else { return };
        let kids: Vec<NodeId> = cx.store.arena().children(node).collect();
        let mut scratch = Vec::new();
        for kid in kids {
            cx.store.free_tree(kid, &mut *cx.effects, &mut scratch);
        }
        let sort = {
            let mut table = self.table.borrow_mut();
            let sort = table
                .sort
                .filter(|&(column, _)| column < self.columns.len());
            table.arrange(sort);
            sort
        };
        let mut build =
            BuildCx::with_parent(cx.store, cx.states, cx.bindings, node).with_lists(cx.lists);
        self.make(&mut build);
        if let Some(handle) = self.handle {
            handle.show_sort(&mut *cx.states, sort);
            self.reselect(&mut *cx.states, handle);
        }
    }

    /// Selects the data rows the table says, as code does.
    fn reselect(&self, w: &mut dyn StateWriter, handle: DataGridHandle) {
        let table = self.table.borrow();
        handle.select_rows(w, &table.shown_rows(&table.selected));
    }
}

/// Data rows as a `List<I64>`.
fn row_list(rows: &[usize]) -> Value {
    Value::List(Rc::new(
        rows.iter().map(|&r| Value::Int(r as i64)).collect(),
    ))
}

/// A `List<GridColumn>` as the grid's columns.
fn columns(value: &Value) -> Vec<GridColumn> {
    let Value::List(columns) = value else {
        return Vec::new();
    };
    columns
        .iter()
        .filter_map(|c| {
            let [title, width, sortable, align] = c.fields()? else {
                return None;
            };
            let mut column = grid_column(title.as_str().unwrap_or_default())
                .width(width.as_float().map_or(120.0, |w| w.max(0.0) as f32))
                .align(match align.as_int() {
                    Some(1) => TextAlign::Center,
                    Some(2) => TextAlign::End,
                    _ => TextAlign::Start,
                });
            if sortable.as_int().is_some_and(|n| n != 0) {
                column = column.sortable();
            }
            Some(column)
        })
        .collect()
}

impl RustWidget for Shown {
    fn build(&mut self, cx: &mut BuildCx<'_>, node: NodeId, events: &WidgetEvents) {
        self.node = Some(node);
        self.events = Some(events.clone());
        self.make(cx);
    }

    fn set(&mut self, cx: &mut StructureCx<'_>, property: usize, value: &Value) {
        match property {
            ROWS => {
                let rows = {
                    let mut table = self.table.borrow_mut();
                    table.rows = value.clone();
                    let len = table.len();
                    table.selected.retain(|&r| r < len);
                    let sort = table.sort;
                    table.arrange(sort);
                    len
                };
                if let Some(handle) = self.handle {
                    handle.set_rows(&mut *cx.states, rows);
                    self.reselect(&mut *cx.states, handle);
                }
            }
            COLUMNS => {
                self.columns = columns(value);
                self.rebuild(cx);
            }
            SELECTED => {
                let len = self.table.borrow().len();
                let rows: Vec<usize> = match value {
                    Value::List(rows) => rows
                        .iter()
                        .filter_map(Value::as_int)
                        .filter_map(|r| usize::try_from(r).ok())
                        .filter(|&r| r < len)
                        .collect(),
                    _ => Vec::new(),
                };
                // The grid's own report coming back: it shows it already.
                if self.table.borrow().selected == rows {
                    return;
                }
                self.table.borrow_mut().selected = rows;
                if let Some(handle) = self.handle {
                    self.reselect(&mut *cx.states, handle);
                }
            }
            LABEL => {
                let label = value.as_str().unwrap_or_default();
                if label != self.label {
                    self.label = label.to_owned();
                    self.rebuild(cx);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(rows: &[[&str; 2]]) -> Table {
        let rows = rows
            .iter()
            .map(|r| Value::List(Rc::new(r.iter().map(|c| Value::str(*c)).collect())))
            .collect();
        let mut table = Table {
            rows: Value::List(Rc::new(rows)),
            ..Table::default()
        };
        table.arrange(None);
        table
    }

    #[test]
    fn rows_sort_by_number_or_letters_and_keep_their_data_place() {
        let mut t = table(&[["b", "10"], ["A", "9"], ["c", "100"]]);
        t.arrange(Some((1, SortOrder::Ascending)));
        assert_eq!(t.order, [1, 0, 2], "9 before 10 before 100");
        t.arrange(Some((0, SortOrder::Descending)));
        assert_eq!(t.order, [2, 0, 1], "c, b, A");
        assert_eq!(t.data_rows(&[0, 2]), [1, 2]);
        assert_eq!(t.shown_rows(&[1, 2]), [2, 0]);
    }
}
