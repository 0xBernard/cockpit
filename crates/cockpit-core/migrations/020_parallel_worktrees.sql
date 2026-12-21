-- A repository identifies shared refs, not a single writable checkout.
-- Writer reservations protect checkouts and output branches independently.
DROP INDEX local_runs_writer;
CREATE INDEX local_runs_running ON local_runs(repository) WHERE status = 'running';
