// Onboarding sample-data step: Retry must never load the sample company over
// a database it has not managed to check.
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it, vi } from 'vitest';
import { mockCommands } from '../../../test/tauri';
import { EmployeeImportStep } from './EmployeeImportStep';

const LOAD_COMMANDS = [
  'bulk_clear_sample_data',
  'bulk_import_review_cycles',
  'bulk_import_employees',
  'bulk_import_ratings',
  'bulk_import_reviews',
  'bulk_import_enps',
];

/** Mock the check plus every load command; returns the load commands called. */
function mockStep(listEmployees: () => unknown, overrides: Record<string, () => unknown> = {}) {
  const calls: string[] = [];
  mockCommands({
    list_employees: listEmployees,
    ...Object.fromEntries(
      LOAD_COMMANDS.map((cmd) => [
        cmd,
        () => {
          calls.push(cmd);
          return overrides[cmd]?.() ?? { inserted: 1, errors: [], warnings: [] };
        },
      ]),
    ),
  });
  return calls;
}

describe('EmployeeImportStep', () => {
  it('checks again on Retry and leaves existing employees alone', async () => {
    vi.spyOn(console, 'error').mockImplementation(() => {});
    let attempts = 0;
    const calls = mockStep(() => {
      attempts += 1;
      if (attempts === 1) throw new Error('database is locked');
      return { employees: [], total: 12 };
    });
    render(<EmployeeImportStep onContinue={() => {}} />);

    await userEvent.click(await screen.findByRole('button', { name: 'Retry' }));

    expect(await screen.findByRole('button', { name: 'Continue' })).toBeInTheDocument();
    expect(attempts).toBe(2);
    expect(calls).toEqual([]);
  });

  it('loads the sample company when there are no employees', async () => {
    const calls = mockStep(() => ({ employees: [], total: 0 }));
    render(<EmployeeImportStep onContinue={() => {}} />);

    expect(await screen.findByRole('button', { name: 'Continue' })).toBeInTheDocument();
    expect(calls).toEqual(LOAD_COMMANDS);
  });

  it('reloads on Retry after a load that failed partway', async () => {
    vi.spyOn(console, 'error').mockImplementation(() => {});
    let ratingAttempts = 0;
    const calls = mockStep(() => ({ employees: [], total: 0 }), {
      bulk_import_ratings: () => {
        ratingAttempts += 1;
        if (ratingAttempts === 1) throw new Error('disk full');
        return { inserted: 1, errors: [], warnings: [] };
      },
    });
    render(<EmployeeImportStep onContinue={() => {}} />);

    await userEvent.click(await screen.findByRole('button', { name: 'Retry' }));

    expect(await screen.findByRole('button', { name: 'Continue' })).toBeInTheDocument();
    expect(calls).toEqual([...LOAD_COMMANDS.slice(0, 4), ...LOAD_COMMANDS]);
  });
});
