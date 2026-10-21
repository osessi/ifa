CREATE TABLE `automation_runs` (
	`id` text PRIMARY KEY NOT NULL,
	`automation_id` text NOT NULL,
	`scheduled_at` integer NOT NULL,
	`started_at` integer,
	`ended_at` integer,
	`status` text NOT NULL,
	`result` text,
	`speech_unsafe` integer DEFAULT false NOT NULL,
	`local_only` integer DEFAULT false NOT NULL,
	`conversation_id` text,
	`recap_id` text
);
--> statement-breakpoint
CREATE INDEX `automation_runs_automation_idx` ON `automation_runs` (`automation_id`,`scheduled_at`);--> statement-breakpoint
CREATE TABLE `automations` (
	`id` text PRIMARY KEY NOT NULL,
	`title` text NOT NULL,
	`instruction` text NOT NULL,
	`times_json` text NOT NULL,
	`date` text,
	`recurrence_json` text,
	`tz` text NOT NULL,
	`state` text NOT NULL,
	`next_run_at` integer,
	`created_at` integer NOT NULL,
	`updated_at` integer NOT NULL,
	`turn_id` text,
	`sends_json` text,
	`deleted_at` integer
);
--> statement-breakpoint
CREATE INDEX `automations_next_run_at_idx` ON `automations` (`next_run_at`);