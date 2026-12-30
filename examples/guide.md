# Worker guide

The worker processes queued jobs.

## Start the worker

Read the port from `service.yaml` and start the worker.

### Check readiness

Wait for the readiness check to succeed before queuing jobs.

## Stop the worker

Let the current job finish before stopping the worker.
