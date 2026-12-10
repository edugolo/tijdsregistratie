-- Catalogues of the organisation: time kinds (absence, overtime, planned extra work) and
-- activities. Plain configuration, no personal data. No seed rows: a new installation starts
-- empty and the organisation imports or enters its own.

CREATE TABLE time_kind (
  id           uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  key          text NOT NULL CHECK (key COLLATE "C" ~ '^[a-z0-9][a-z0-9_-]{0,39}$'),
  label        text NOT NULL CHECK (length(label) BETWEEN 1 AND 60),
  colour       text NOT NULL CHECK (colour ~ '^#[0-9a-f]{6}$'),
  category     text NOT NULL CHECK (category IN ('absence', 'overtime_take', 'overtime_accrue', 'planned_extra')),
  export_code  text CHECK (export_code IS NULL OR export_code COLLATE "C" ~ '^[A-Za-z0-9][A-Za-z0-9_.-]{0,19}$'),
  pay          text NOT NULL DEFAULT 'paid' CHECK (pay IN ('paid', 'leave', 'unpaid')),
  entered_by   text NOT NULL DEFAULT 'manager' CHECK (entered_by IN ('manager', 'employee')),
  -- false: the payroll provider fills it itself (for example a public holiday)
  exported     boolean NOT NULL DEFAULT true,
  sort_order   smallint NOT NULL DEFAULT 0,
  active       boolean NOT NULL DEFAULT true,
  created_at   timestamptz NOT NULL DEFAULT now(),
  updated_at   timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX time_kind_key_idx ON time_kind (key);
-- At most one active accrual kind: it codes the overtime part of worked minutes.
CREATE UNIQUE INDEX time_kind_one_accrue_idx ON time_kind (category)
  WHERE category = 'overtime_accrue' AND active;

CREATE TABLE activity (
  id          uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  key         text NOT NULL UNIQUE CHECK (key COLLATE "C" ~ '^[a-z0-9][a-z0-9_-]{0,39}$'),
  label       text NOT NULL CHECK (length(label) BETWEEN 1 AND 60),
  colour      text NOT NULL CHECK (colour ~ '^#[0-9a-f]{6}$'),
  cost_centre text CHECK (cost_centre IS NULL OR length(cost_centre) BETWEEN 1 AND 50),
  sort_order  smallint NOT NULL DEFAULT 0,
  active      boolean NOT NULL DEFAULT true,
  created_at  timestamptz NOT NULL DEFAULT now()
);

-- Staff kinds: whether people of this type clock in and whether their extra hours count as overtime.
ALTER TABLE contract_type
  ADD COLUMN clocks boolean NOT NULL DEFAULT true,
  ADD COLUMN accrues_overtime boolean NOT NULL DEFAULT true;

-- A day off may carry a kind (for example a public holiday).
ALTER TABLE day_off ADD COLUMN time_kind_id uuid REFERENCES time_kind (id);

-- Stable keys for the configuration import of places (site names are not unique).
ALTER TABLE site ADD COLUMN key text UNIQUE
  CHECK (key IS NULL OR key COLLATE "C" ~ '^[a-z0-9][a-z0-9_-]{0,39}$');
ALTER TABLE site_group ADD COLUMN key text UNIQUE
  CHECK (key IS NULL OR key COLLATE "C" ~ '^[a-z0-9][a-z0-9_-]{0,39}$');
