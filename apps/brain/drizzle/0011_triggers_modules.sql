CREATE TABLE `modules` (
	`id` text PRIMARY KEY NOT NULL,
	`kind` text NOT NULL,
	`name` text NOT NULL,
	`version` text NOT NULL,
	`config_json` text NOT NULL,
	`manifest_json` text NOT NULL,
	`source_policy` text NOT NULL,
	`enabled` integer DEFAULT false NOT NULL,
	`status` text NOT NULL,
	`installed_at` integer NOT NULL,
	`updated_at` integer NOT NULL,
	CONSTRAINT "modules_kind_check" CHECK("modules"."kind" IN ('mcp_stdio', 'mcp_http', 'ts')),
	CONSTRAINT "modules_source_policy_check" CHECK("modules"."source_policy" IN ('online', 'local', 'refuse'))
);
--> statement-breakpoint
ALTER TABLE `automations` ADD `on_json` text;