CREATE TABLE dbo.zz_plan_c (id int CONSTRAINT zz_plan_c_pk PRIMARY KEY, name nvarchar(20), city nvarchar(20));
CREATE INDEX zz_plan_c_city ON dbo.zz_plan_c (city);
CREATE TABLE dbo.zz_plan_o (id int IDENTITY CONSTRAINT zz_plan_o_pk PRIMARY KEY, c_id int, amount int);
CREATE INDEX zz_plan_o_c ON dbo.zz_plan_o (c_id);
CREATE TABLE dbo.zz_plan_s (c_id int, amount int, INDEX zz_plan_s_cs CLUSTERED COLUMNSTORE);
WITH s(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM s WHERE n < 200) INSERT INTO dbo.zz_plan_c SELECT n, CONCAT(N'n', n), CONCAT(N'city', n % 7) FROM s OPTION (MAXRECURSION 0);
WITH s(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM s WHERE n < 2000) INSERT INTO dbo.zz_plan_o (c_id, amount) SELECT n % 200 + 1, n % 97 FROM s OPTION (MAXRECURSION 0);
INSERT INTO dbo.zz_plan_s SELECT c_id, amount FROM dbo.zz_plan_o;
