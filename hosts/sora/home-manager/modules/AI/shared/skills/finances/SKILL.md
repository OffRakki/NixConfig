---
name: finances
description: Manage Lucky's personal finance Google Spreadsheet ("Finanças Dekki"), FruteiraLab's business spreadsheet ("Finanças Fruteira"), Firefly III / Ghostfolio sync, 3-bucket budgeting, and visual spreadsheet design standards.
---

# Finances (`Finanças Dekki`, `Finanças Fruteira`, Firefly III & Ghostfolio)

Use this skill alongside `firefly`, `gdrive`, and `gsheets` whenever working on Lucky's personal finance spreadsheet (`Finanças Dekki`), FruteiraLab's 3D-printing business spreadsheet (`Finanças Fruteira`), syncing transactions/investments across Firefly III and Ghostfolio, or designing new finance spreadsheets.

## Spreadsheet Scope & Separation

Each spreadsheet has its own distinct scope, naming conventions, and boundaries — **never mix business and personal entries** unless Lucky explicitly asks to record a personal reimbursement or split:

| Spreadsheet | Scope | Discovery Query (`gdrive files search --query "..."`) | Sync Targets |
| --- | --- | --- | --- |
| **`Finanças Dekki`** | Personal finances (`Lucky`) | `name = 'Finanças Dekki' and mimeType = 'application/vnd.google-apps.spreadsheet' and trashed = false` | Firefly III + Ghostfolio + Divine Codex |
| **`Finanças Fruteira`** | FruteiraLab 3D-printing business (`Fernando` & `Vick`) | `name = 'Finanças Fruteira' and mimeType = 'application/vnd.google-apps.spreadsheet' and trashed = false` | Standalone business ledger + Divine Codex (do **not** sync to personal Firefly III unless explicitly requested) |

## Source of Truth & Sync Priority

- **Primary source of truth:** Each Google Spreadsheet (`Finanças Dekki` for personal, `Finanças Fruteira` for FruteiraLab) is the **source of truth** for its domain.
- **Bidirectional accuracy (personal):** Both **Firefly III** and the **`Finanças Dekki` spreadsheet** must stay in sync with accurate data across transactions, recurring subscriptions, 3-bucket budgets, `Parcelado` tags, real-world account balances, and open credit card bills. When they diverge, reconcile Firefly III to match `Finanças Dekki` (unless Lucky specifies otherwise).

## Privacy & Discovery

- **Never hardcode** spreadsheet IDs, personal balances, real monetary caps, account numbers, buyer usernames/order IDs, or private bill details in NixConfig or skills.
- Always resolve spreadsheet IDs dynamically at runtime via `gdrive` using the queries above, then read/write via `gsheets` (`gsheets readonly read`, `gsheets mutate batch`, `gsheets mutate raw-batch`).
- Keep Firefly III and `Finanças Dekki` in sync whenever adding, editing, or deleting personal transactions or recurring subscriptions (load `firefly` for Firefly III API details).

## Spreadsheet Design & Visual Symmetry Guide

Follow these standards whenever creating, extending, or polishing any finance spreadsheet so every sheet looks cohesive, balanced, and scannable at a glance:

### Visual Language
- **No native Google Charts:** Prefer **KPI hero cards**, **structured summary cards**, **color-coded status pills**, **conditional formatting**, and inline **`REPT("█", ...)` progress bars** — cleaner, denser, and never overlap data.
- **Typography:** **`Inter`** everywhere. Banner title `14–16pt bold`, subtitle `9pt muted`, card headers `10pt bold`, column subheaders `9pt bold`, data `10pt regular`, KPI big numbers `18–20pt bold`.
- **Canvas & Gridlines:** Hide gridlines (`hideGridlines: true`) on dashboard (`Resumo`) tabs; keep subtle horizontal borders (`#e2e8f0`) inside cards and clean white card surfaces.
- **Color Palette (Dark Slate + Semantic Soft Pills):**
  - Banner header: `#0f172a` (white text, `#94a3b8` subtitle)
  - Card / table headers: `#1e293b` (white text)
  - Subheaders / total rows: `#f1f5f9` (`#0f172a` or `#475569` text)
  - Borders: `#e2e8f0`
  - **Editable inputs:** soft blue fill `#eff6ff` with `#1d4ed8` bold text so users instantly know which cells are safe to type into
  - **Semantic pills:** Positive / Paid / In-budget `#dcfce7` / `#15803d`; Warning / Pending / In-use `#fef3c7` / `#b45309`; Negative / Over-budget / Out `#fee2e2` / `#b91c1c`; Direct / Info `#eff6ff` / `#1d4ed8`; Marketplace / Shopee `#ffedd5` / `#c2410c`; Installment (`Sim`) `#ede9fe` / `#6d28d9`.
- **Number & Date Formatting:** Brazilian currency `"R$" #,##0.00` (right-aligned), percentages `0.0%` (right-aligned), quantities `#,##0` (centered), dates `dd/mm/yyyy` or `yyyy-mm-dd` (centered), months `'YYYY-MM` formatted as `TEXT` (centered).

### Symmetry & Layout Discipline
- **Balanced Grid Geometry:** Design dashboards on a consistent column grid (typically 11 columns `A:K`) split symmetrically into **left + right card pairs** separated by a dedicated spacer column (`F`, or a well-proportioned column when shared with a wider lower table).
- **Aligned Edges & Card Rhythm:** Match top/bottom edges of paired cards, keep uniform 1-row gaps between vertical sections, and align KPI cards evenly across the full dashboard width (e.g., 4 cards spanning `A:K` cleanly).
- **No Clipped Text or Cramped Numbers:** Always set explicit `pixelSize` column widths and row heights (`updateDimensionProperties`) so headers, currency values, pills, and subtitles never clip or wrap awkwardly.
- **Frozen Controls Above Filters:** Freeze title/control/header rows (`frozenRowCount`) above data tables, and keep any filter toolbars or summary bars **above** the `BasicFilter` range so filtering never hides controls.
- **Verify Every Build Visually via Read-Back:** After every structural or formula batch, read back evaluated dashboard ranges with `--value-render-option FORMATTED_VALUE` to confirm zero `#REF!`, `#ERROR!`, `#N/A`, `0`-value broken ranges, or shifted references.

## Personal Spreadsheet Architecture (`Finanças Dekki`)

### `Resumo` (Dashboard)

- **Hero & Selector (`Rows 1–6`)**:
  - `B2`: editable `Mês em foco` (`YYYY-MM` text) — drives all monthly metrics across the dashboard.
  - 4 KPI cards: `Patrimônio Líquido`, `Gasto no Mês`, `Restante da Meta`, `Assinaturas / Mês`.
- **`PATRIMÔNIO & CONTAS` (`A8:E18`) & `FATURAS EM ABERTO` / `MÊS EM FOCO` (`G8:K11`)**:
  - Editable real-world cash balances (`B9:B12`, bank accounts + cofrinhos) and open credit card bills (`H9:H10`) highlighted in soft blue.
  - Investment rows (`B13:B15`), their `Detalhes` (`E13:E16`), and `Total Investido (RF + RV)` (`H16:K16`) link dynamically to the `Investimentos` tab via `SUMIFS` / direct formulas (never overwrite with hardcoded values).
  - Auto-computed Gross Assets (`B16`), Open Bills (`B17`), Net Worth (`B18`), and monthly cashflow (`K9:K11`).
- **`LIQUIDEZ & COMPROMISSOS` (`G13:K20`)**:
  - Liquidity breakdown (`Contas + Cofrinhos`, `Saldo Livre pós-Faturas`, `Total Investido`)
  - Monthly 3-bucket breakdown (`Parcelado no Mês`, `Gastos Fixos (Assinaturas)`, `Gastos a Mais (Avulsos)`)
  - `Parcelas Futuras` (scheduled future installments)
- **`METAS DO MÊS (3 BALDES)` (`A22:E26`) & `COMPOSIÇÃO & PROGRESSO DA META` (`G22:K26`)**:
  - Dedicated 3-bucket target card with editable blue monthly caps (`B23:B25`) for Fixed, Installments, and Extra/Leisure spending, live `Gasto`, `Restante`, `Dentro da meta` / `Acima da meta` pills, and `REPT("█", ...)` progress bars.
- **`GASTOS POR CATEGORIA` (`A28:E40`) & `PANORAMA MENSAL` (`G28:K40`)**:
  - Category totals for the focused month vs overall, and multi-month timeline against the monthly cap.

### `Lançamentos` (Master Ledger)

- **Frozen Rows 1–4** (kept above the Basic Filter so filtering never hides controls):
  - **Row 1**: `Ano` dropdown (`C1`), `Limpar filtro` checkbox (`E1`), live visible sum `=SUBTOTAL(109,E5:E)` (`G1`), and visible item count `=SUBTOTAL(103,A5:A)` (`H1`).
  - **Rows 2–3**: 12 clickable month checkboxes (`A3:L3`, labels `'01 Jan`..`'12 Dez` in `A2:L2`) backed by a bound `onEdit(e)` Apps Script that mutates the main table's Basic Filter on `Parcelado` (col 7) and `Mês` (col 11).
  - **Row 4**: Table headers (`Data`, `Descrição`, `Categoria`, `Tipo`, `Valor`, `Status`, `Parcelado`, `Destino`, `Assinatura`, `Observações`, `Mês`, `Valor Líquido`, `Orçamento`, `ID`) with Basic Filter starting at `A4:N503`.
- **Header-row `ARRAYFORMULA`s**:
  - `F4` (`Status`): `Realizado` vs `Futuro` based on `TODAY()`.
  - `K4` (`Mês`): `TEXT(A5:A,"yyyy-mm")`.
  - `L4` (`Valor Líquido`): signed amount (`-E` for `Saída`, `+E` for `Entrada`).
- **Dropdowns**: `Categoria`, `Tipo`, `Parcelado` (`Sim`/`Não`), `Orçamento`.

### `Assinaturas` (Subscriptions)

- Frozen Row 1 summary bar (`SUMIF` active monthly total, `*12` annual total, `COUNTIF` active count).
- Row 3 headers; Rows 4+ recurring subscriptions.

### `Orçamento` (Budget)

- Monthly cap and category overview referenced by `Resumo`.

### `Investimentos` (Portfolio — Ghostfolio Parity)

- Mirrors Ghostfolio holdings and trade history (`HISTÓRICO DE ORDENS` in `A23:H100`).
- `POSIÇÕES ATUAIS` (`A10:K16`) rolls up quantities and cost basis via `SUMIF` from the orders table, computes live B3 prices via `=IFERROR(GOOGLEFINANCE("BVMF:"&ticker,"price"), <fallback>)`, and highlights manual fixed-income values (`G10`) and estimated CDB IR (`B18`) in soft blue.
- Feeds `Resumo!B13:B15`, `E13:E16`, and `H16:K16` automatically.

### `VR` Tab — Strict Read-Only Values Rule

- **Never modify values, formulas, or table data on the `VR` tab** unless Lucky explicitly asks to change its data.
- Visual/formatting-only updates are allowed when requested.

## Business Spreadsheet Architecture (`Finanças Fruteira` — FruteiraLab)

Dedicated Portuguese business spreadsheet for **FruteiraLab** (3D-printing venture by **Fernando & Vick**). Always use **`Fernando`** and **`Vick`** (never `Lucky` or `Irmã`) inside this spreadsheet, and **do not** add a partner-split card on `Resumo`.

### Tab Layout (5 Tabs)

- **`Resumo` (Dashboard):**
  - **Hero KPIs (`A4:K6`):** `Total Investido (Despesas)`, `Receita Líquida (Vendas)` (subtitle shows gross sales, marketplace fees, and order count), `Resultado Líquido`, and `Parcelas em Aberto`.
  - **Middle pair (`Rows 8–16`):** Left `GASTOS POR CATEGORIA` (`A8:E16`) with `REPT("█", ...)` share bars (`Equipamentos`, `Filamentos`, `Embalagens`, `Insumos & Acessórios`, `Frete & Logística`, `Marketing & Taxas`, `Outros`); Right `RESUMO OPERACIONAL` (`G8:K14`) showing `Filamentos em Estoque` (spools & kg), `Custo Médio / kg Filamento`, `Já Pago (Realizado)`, `A Pagar (Futuro)`, and `Payback (Progresso)`.
  - **Bottom pair (`Rows 18–32`):** Left `FLUXO DE CAIXA MENSAL` (`A18:F32`) comparing monthly `Despesas / Parcelas` vs net `Vendas (Receita)` with `Positivo`/`Investimento` pills; Right `VENDAS POR CANAL` (`G18:K22`) breaking down `Shopee` vs `Direto` (`Pedidos`, `Bruto`, `Taxas`, `Líquido`).
- **`Compras` (Order-Level Purchases):**
  - 1 row per purchase order with `Data`, `Descrição`, `Categoria`, `Fornecedor`, `Qtd`, `Valor Total`, `Forma / Parcelas`, `Quem Pagou` dropdown (`Fernando`, `Vick`, `Dividido 50/50`, `Caixa Fruteira`, `A definir`), `Status`, `Mês`, and `Observações`.
  - Record actual **paid** total after discounts (note list price or coupon/discount in `Observações`). For installment purchases where `N × parcela` differs slightly from list price, record the exact installment sum.
- **`Parcelas` (Monthly Cashflow Schedule):**
  - Expands every purchase from `Compras` into its monthly billing entries (`1/N..N/N` for installments, `1x` for cash purchases) with auto `Status` (`Realizado`/`Futuro` via `TODAY()`) and `Mês` (`ARRAYFORMULA`). Feeds `Resumo` realized/future totals and monthly cashflow.
- **`Vendas` (Sales & Marketplace Fees):**
  - 12 columns (`Data`, `Canal`, `Cliente`, `Produto`, `Variação / Cor`, `Qtd`, `Valor Bruto`, `Taxa Canal`, `Valor Líquido`, `Status`, `Mês`, `Observações / Pedido`).
  - **Shopee fee rule:** Log `Valor Bruto` as the **base product price × quantity** (not Shopee's buyer-paid total, which varies with buyer shipping and platform vouchers — preserve buyer-paid total + Order ID in `Observações / Pedido`). `Taxa Canal` auto-calculates `=IF(B="Shopee", ROUND(G*0.2801603206, 2), 0)` (`28.01603206%`), and `Valor Líquido` auto-calculates `=G-H`.
  - **Direct sales (`Direto`):** `Taxa Canal` is `0`; `Valor Líquido = Valor Bruto`.
  - `Resumo` always aggregates **`Valor Líquido`** (`Vendas!I5:I500`) for net revenue, monthly cashflow, and payback.
- **`Filamentos` (Spool Inventory):**
  - 1 row per spool (`Data Compra`, `Material`, `Cor`, `Marca / Loja`, `SKU`, `Peso Inicial (g)`, `Custo (R$)`, `Status` dropdown `Lacrado`/`Em uso`/`Acabou`, `Observações`).
  - When counting active spools in `Resumo`, always guard against blank rows with `COUNTIFS(Filamentos!B5:B200,"<>",Filamentos!H5:H200,"<>Acabou")`.

## Personal Transaction Categorization Rules (`Finanças Dekki` & Firefly III)

Apply these rules consistently whenever logging or reconciling transactions across `Finanças Dekki` and Firefly III:

### 1. Transaction Type (`Tipo` / Destination Tab)

- **`Saída` (Firefly `withdrawal`)** → Log in `Lançamentos`. Any real expense leaving Lucky's accounts (purchases, bills, subscriptions, installments, gifts, fees).
- **`Entrada` (Firefly `deposit`)** → Log in `Lançamentos`. Income, reimbursements, refunds, cashbacks, or dividends credited to cash accounts.
- **Internal Transfers (own accounts / cofrinhos / paying a credit card bill)** → Do **not** log as `Saída` in `Lançamentos` (avoids double-counting spending). In Firefly III, record as a `transfer` between asset/`ccAsset` accounts.
- **Investment Trades & Contributions (stocks, ETFs, FIIs, CDBs)** → Log in **`Investimentos` (`HISTÓRICO DE ORDENS`)** and **Ghostfolio** (not as a `Saída` expense in `Lançamentos`).

### 2. Expense Category (`Categoria` — Exact Spelling Required)

Always pick from the **10 existing categories** (never invent new ones without asking, and preserve exact spelling including no accent on `Saude` so `Resumo` `SUMIFS` matches):

| Category | Use for |
| --- | --- |
| `Assinaturas` | Recurring digital, telecom, streaming, cloud, AI, and membership plans |
| `Comida` | Meals, groceries, supermarkets, delivery (iFood), restaurants, coffee/bakery |
| `Sobremesa` | Sweets, desserts, ice cream, açaí, candy |
| `Carro` | Fuel, parking, tolls, maintenance, car wash, automotive fees/docs |
| `Estudo` | Courses, books, tuition, certifications, educational materials/tools |
| `Saude` | Pharmacy, medical/dental visits, exams, therapy, health/fitness supplies |
| `Higiene` | Personal care, toiletries, haircut/barber, cosmetics, grooming items |
| `Lazer` | Entertainment, outings, cinema, bars, games, hobbies, trips, events |
| `Tech` | Electronics, hardware, peripherals, one-off software, homelab/3D printing parts |
| `Extra` | Gifts, donations, miscellaneous or unexpected one-offs that don't fit the 9 above |

### 3. 3-Bucket Spending Classification (`Parcelado`, `Assinatura`, `Orçamento`)

All monthly summaries on `Resumo` split `Tipo = "Saída"` rows in `Lançamentos` into three mutually exclusive buckets that sum exactly to `Gasto no Mês`. Follow this decision order:

1. **Parcelados** (`Gastos Parcelados`): Installment purchase (`N/M` in description or explicitly split across months) → set `Parcelado = "Sim"`, tag `Parcelado` in Firefly III, and log each monthly installment `1/N..N/N` on its billing month so `Status` (`Realizado`/`Futuro`) and `Parcelas Futuras` stay accurate.
2. **Gastos Fixos (Assinaturas)**: Not an installment (`Parcelado = "Não"`) AND recurring subscription/fixed plan (`Assinatura <> ""`) → fill the `Assinatura` column and assign to the fixed-costs budget in Firefly III.
3. **Gastos a Mais (Avulsos / Lazer e Extras)**: Not an installment (`Parcelado = "Não"`) AND one-off/variable (`Assinatura = ""`) → leave `Assinatura` blank and assign to the extra/leisure budget in Firefly III.

### 4. Default Payment Method (Credit Card)

- **Default to Credit Card (`Cartão Lucky`):** Unless Lucky explicitly specifies PIX, debit, cash, or `Cartão Deby`, assume new expenses were paid on credit on **`Cartão Lucky`**.
- Whenever logging a credit card expense (or the current month's `1/N` installment), automatically increment the corresponding open card bill in **both** `Resumo` (`FATURAS EM ABERTO`) and the matching `ccAsset` account in Firefly III.
- PIX/debit purchases are rare — Lucky will explicitly mention when a purchase is PIX/debit (in which case deduct from the bank account instead of bumping the credit card bill).

## Sync & Reconciliation Rules

- **Dual-write:** When logging new expenses, updating balances/bills, changing caps, or deleting mistakes, update both the `Finanças Dekki` spreadsheet (source of truth) and Firefly III so both stay accurate and aligned.
- **Divine Codex tracking (Obsidian):** Keep durable finance context, payment plans, Lumis shared-equipment splits/reimbursements, architectural changes, and session summaries tracked in Ciel's Obsidian vault under `Maps/Personal_Finances_Map.md` (load `ciel-brain` before reading/writing; use `_` in filenames, zero spaces, and keep indexes linked).
- **3-bucket alignment in Firefly III:** Assign every withdrawal to its matching 3-bucket budget (`Gastos Fixos (Assinaturas)`, `Gastos Parcelados`, or `Gastos a Mais (Lazer/Extras)`), tag installment rows with `Parcelado`, and point active recurrences to the fixed-costs budget.
- **Firefly recurrences:** `POST /api/v1/recurrences` requires `destination_id` (not just `destination_name`) and `transactions[0].bill_id` to link to a bill.
- **Month spending vs open card bills:** Expect a gap between `Gasto no Mês` and open credit card statements due to billing-cycle overlap (prior-month charges on the current statement) and payment-method mix (PIX/debit vs credit card).

## Ghostfolio (Investments Tracker)

- **Endpoint:** `http://localhost:3333` (REST API `/api/v1/`, built-in MCP `/mcp`).
- **Auth:** Exchange `/run/secrets/ghostfolioSecurityToken` (`sops.secrets.ghostfolioSecurityToken`, owner `rakki`) via `POST http://localhost:3333/api/v1/auth/anonymous` with `{"accessToken": "<token>"}` to get a short-lived `authToken` JWT, then send `Authorization: Bearer <authToken>`.
- **Brazilian market tickers:** B3 stocks, FIIs, and ETFs resolve through Yahoo Finance with the `.SA` suffix (`GET /api/v1/symbol/lookup?query=<TICKER>`). Fixed-income holdings without public quotes use manual/custom assets.
- **Sync discipline:** Keep investment balances and positions aligned with the `Finanças Dekki` spreadsheet (source of truth).

## Google Sheets API & CLI Gotchas

- **Inserting rows at the top of `Lançamentos` (Row 5):** Inserting a row at `startIndex: 4` (Row 5) causes Google Sheets to shift every `5:` range reference in `Lançamentos` header `ARRAYFORMULA`s (`F4`, `K4`, `L4`), `SUBTOTAL`s (`G1:H1`), and `Resumo`/`Orçamento` formulas from `5:` to `6:`, silently excluding the new Row 5. Prefer appending at the bottom of `Lançamentos` (zero formula shifts), or immediately re-anchor shifted `6:` references back to `5:` and verify totals.
- **Native Sheets date serials in `raw-batch` `updateCells`:** Writing dates as `stringValue` (`"2026-11-22"`) breaks `TODAY()` comparisons in `Lançamentos!F4` (`Status` treats any text string as `> TODAY()`, marking realized rows `Futuro`). Always write dates as Sheets serial numbers `(date - 1899-12-30).days` with `numberFormat` `DATE` (`yyyy-mm-dd`).
- **Active Basic Filter + `copyPaste`:** `copyPaste` fails with `400` when the target range contains filtered-out rows; use `repeatCell` for formatting new rows instead.

- **`en_US` locale date auto-parsing**: Always prefix `YYYY-MM` and short month labels (`'01 Jan`, `'03 Mar`, `'06 Jun`, `'07 Jul`, `'11 Nov`, `'2026-11`) with `'` and format cells as `TEXT`, or `USER_ENTERED` parses them as dates and breaks `SUMIFS` against `TEXT(A5:A,"yyyy-mm")`.
- **Conditional formatting API**: Use `NUMBER_GREATER_THAN_EQ` (not `NUMBER_GREATER_OR_EQUAL`). Delete stale rules before re-applying to avoid stacking duplicates.
- **Native typed Tables**: Typed Tables block `setDataValidation`; removing a table with `deleteTable` wipes its cells, so rewrite data immediately afterward.
- **Filtered rows**: Never `mergeCells` across rows inside an active `BasicFilter`. Keep interactive controls in frozen rows above the filter range.
- **`gsheets` CLI `insertDimension`**: `startIndex: 0` can be dropped by Go `omitempty`; to insert above row 1, insert at `startIndex: 1` and `copyPaste` row 1 down.
- **Image export**: `gsheets readonly export --format png` requires `pdftoppm` (`nixpkgs#poppler-utils`) in `PATH`.
