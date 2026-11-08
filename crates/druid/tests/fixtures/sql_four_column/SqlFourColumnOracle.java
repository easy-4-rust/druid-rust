import com.alibaba.druid.DbType;
import com.alibaba.druid.sql.SQLUtils;
import com.alibaba.druid.sql.ast.SQLStatement;
import com.alibaba.druid.sql.visitor.ParameterizedOutputVisitorUtils;
import com.alibaba.druid.wall.WallUtils;
import com.alibaba.druid.wall.spi.DB2WallProvider;
import com.alibaba.druid.wall.spi.MySqlWallProvider;
import com.alibaba.druid.wall.spi.OracleWallProvider;
import com.alibaba.druid.wall.spi.PGWallProvider;
import com.alibaba.druid.wall.spi.SQLServerWallProvider;

import java.io.BufferedReader;
import java.io.BufferedWriter;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStreamReader;
import java.io.OutputStreamWriter;
import java.nio.charset.StandardCharsets;

/**
 * Live Java oracle for the migration-completion-roadmap task 4.2 four-column differential.
 *
 * Input TSV (UTF-8, no header expected here; the harness validates the header):
 *   case_id \t db_type \t sql
 *
 * Output TSV (UTF-8, escaped tabs/newlines):
 *   case_id \t parse_ok \t parse_stmt_count \t parse_stmt_types \t parse_error
 *    \t format_ok \t format_out \t param_ok \t param_out \t wall_valid \t wall_provider
 *
 * Columns map to the Java entry points:
 *   parse  = SQLUtils.parseStatements(sql, DbType)
 *   format = SQLUtils.format(sql, DbType)
 *   param  = ParameterizedOutputVisitorUtils.parameterize(sql, DbType)
 *   wall   = WallUtils.isValidateXxx (five public dialects); doris uses the
 *            MySQL-family fallback because Druid 1.2.28 ships no Doris wall provider.
 */
public class SqlFourColumnOracle {

    public static void main(String[] args) throws Exception {
        if (args.length != 2) {
            throw new IllegalArgumentException("usage: SqlFourColumnOracle <inputs.tsv> <outputs.tsv>");
        }
        String inputsPath = args[0];
        String outputPath = args[1];
        try (BufferedReader reader = new BufferedReader(
                new InputStreamReader(new FileInputStream(inputsPath), StandardCharsets.UTF_8));
             BufferedWriter writer = new BufferedWriter(
                new OutputStreamWriter(new FileOutputStream(outputPath), StandardCharsets.UTF_8))) {
            writer.append("case_id\tparse_ok\tparse_stmt_count\tparse_stmt_types\tparse_error")
                  .append("\tformat_ok\tformat_out\tparam_ok\tparam_out\twall_valid\twall_provider")
                  .append("\r\n");
            String line;
            while ((line = reader.readLine()) != null) {
                if (line.isEmpty() || line.startsWith("case_id\t")) {
                    continue;
                }
                String[] parts = line.split("\t", 3);
                if (parts.length != 3) {
                    throw new IllegalStateException("bad input row: " + line);
                }
                writer.append(escape(parts[0])).append('\t').append(observe(parts[1], parts[2])).append("\r\n");
            }
        }
    }

    private static String observe(String dbTypeName, String sql) {
        DbType dbType = DbType.of(dbTypeName);
        if (dbType == null) {
            throw new IllegalStateException("unknown db_type: " + dbTypeName);
        }

        StringBuilder out = new StringBuilder();

        // ---- parse column ----
        boolean parseOk;
        int parseCount = 0;
        String parseTypes = "";
        String parseError = "";
        try {
            java.util.List<SQLStatement> statements = SQLUtils.parseStatements(sql, dbType);
            parseOk = true;
            parseCount = statements.size();
            StringBuilder types = new StringBuilder();
            for (SQLStatement statement : statements) {
                if (types.length() > 0) {
                    types.append('|');
                }
                types.append(statement.getClass().getSimpleName());
            }
            parseTypes = types.toString();
        } catch (Throwable t) {
            parseOk = false;
            parseError = t.getClass().getSimpleName() + ": " + firstLine(t.getMessage());
        }
        out.append(parseOk).append('\t')
           .append(parseCount).append('\t')
           .append(parseTypes).append('\t')
           .append(escape(parseError));

        // ---- format column ----
        boolean formatOk;
        String formatOut = "";
        try {
            formatOut = SQLUtils.format(sql, dbType);
            formatOk = true;
        } catch (Throwable t) {
            formatOk = false;
            formatOut = t.getClass().getSimpleName() + ": " + firstLine(t.getMessage());
        }
        out.append('\t').append(formatOk).append('\t').append(escape(formatOut));

        // ---- parameterize column ----
        boolean paramOk;
        String paramOut = "";
        try {
            paramOut = ParameterizedOutputVisitorUtils.parameterize(sql, dbType);
            paramOk = true;
        } catch (Throwable t) {
            paramOk = false;
            paramOut = t.getClass().getSimpleName() + ": " + firstLine(t.getMessage());
        }
        out.append('\t').append(paramOk).append('\t').append(escape(paramOut));

        // ---- wall column ----
        String[] wall = wallCheck(dbTypeName, sql);
        out.append('\t').append(wall[0]).append('\t').append(wall[1]);
        return out.toString();
    }

    private static String[] wallCheck(String dbTypeName, String sql) {
        if ("db2".equals(dbTypeName)) {
            return new String[]{String.valueOf(WallUtils.isValidateDB2(sql)), "db2"};
        }
        if ("postgresql".equals(dbTypeName)) {
            return new String[]{String.valueOf(WallUtils.isValidatePostgres(sql)), "postgresql"};
        }
        if ("mysql".equals(dbTypeName)) {
            return new String[]{String.valueOf(WallUtils.isValidateMySql(sql)), "mysql"};
        }
        if ("oracle".equals(dbTypeName)) {
            return new String[]{String.valueOf(WallUtils.isValidateOracle(sql)), "oracle"};
        }
        if ("sqlserver".equals(dbTypeName)) {
            return new String[]{String.valueOf(WallUtils.isValidateSqlServer(sql)), "sqlserver"};
        }
        if ("doris".equals(dbTypeName)) {
            // Druid 1.2.28 ships no Doris wall provider; the Doris parser family is
            // MySQL (DorisStatementParser extends StarRocksStatementParser), so the
            // comparison runs the MySQL provider on both sides and is labeled as a
            // fallback rather than a native Doris wall contract.
            return new String[]{String.valueOf(new MySqlWallProvider().checkValid(sql)), "mysql_fallback"};
        }
        return new String[]{"NA", "none"};
    }

    private static String firstLine(String message) {
        if (message == null) {
            return "";
        }
        int index = message.indexOf('\n');
        return index >= 0 ? message.substring(0, index) : message;
    }

    private static String escape(String value) {
        if (value == null) {
            return "";
        }
        return value
                .replace("\\", "\\\\")
                .replace("\t", "\\t")
                .replace("\r", "\\r")
                .replace("\n", "\\n");
    }
}
